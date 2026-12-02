<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import ProgressPie from '../../lib/ui/ProgressPie.svelte';
  import { theme } from '../../lib/ui/theme.svelte';
  import InlineListCreator from '../sidebar/InlineListCreator.svelte';
  import {
    MOBILE_SMART_LISTS,
    type MobileAreaItem,
    type MobileNavCounts,
    type MobileProjectItem,
    type MobileViewId,
    type SmartListId,
  } from './types';

  interface Props {
    open?: boolean;
    activeView: MobileViewId;
    counts: MobileNavCounts;
    areas?: readonly MobileAreaItem[];
    projects?: readonly MobileProjectItem[];
    collapsedAreas?: Record<string, boolean>;
    onClose?: () => void;
    onSelectView?: (view: MobileViewId) => void;
    onToggleArea?: (areaId: string) => void;
    onCreateProject?: (payload: { title: string; areaId: string | null }) => void | Promise<void>;
    onCreateArea?: (payload: { name: string }) => void | Promise<void>;
    onOpenSearch?: () => void;
    onOpenManageTags?: () => void;
    onToggleTheme?: () => void;
    onOpenPreferences?: () => void;
    onOpenShortcuts?: () => void;
  }

  let {
    open = $bindable(false),
    activeView,
    counts,
    areas = [],
    projects = [],
    collapsedAreas = {},
    onClose,
    onSelectView,
    onToggleArea,
    onCreateProject,
    onCreateArea,
    onOpenSearch,
    onOpenManageTags,
    onToggleTheme,
    onOpenPreferences,
    onOpenShortcuts,
  }: Props = $props();

  const SWIPE_CLOSE_THRESHOLD = 56;

  let dragging = $state(false);
  let dragOffsetX = $state(0);
  let pointerDragActive = $state(false);
  let creatorOpen = $state(false);
  let startX = 0;
  let startY = 0;
  let gestureSource: 'touch' | 'pointer' | null = null;
  let horizontalLocked = false;
  let localCollapsed = $state<Record<string, boolean>>({});

  const activeProjects = $derived(projects.filter((project) => !project.completed));

  const standaloneProjects = $derived(
    activeProjects.filter((project) => !project.areaId || !areas.some((a) => a.id === project.areaId)),
  );

  function projectsForArea(areaId: string): MobileProjectItem[] {
    return activeProjects.filter((project) => project.areaId === areaId);
  }

  function isAreaCollapsed(areaId: string): boolean {
    if (areaId in collapsedAreas) return Boolean(collapsedAreas[areaId]);
    return Boolean(localCollapsed[areaId]);
  }

  function handleToggleArea(areaId: string): void {
    if (onToggleArea) {
      onToggleArea(areaId);
    } else {
      localCollapsed = { ...localCollapsed, [areaId]: !localCollapsed[areaId] };
    }
  }

  function dismiss(): void {
    if (!open) return;
    open = false;
    dragging = false;
    dragOffsetX = 0;
    pointerDragActive = false;
    creatorOpen = false;
    gestureSource = null;
    horizontalLocked = false;
    onClose?.();
  }

  function selectAndClose(view: MobileViewId): void {
    onSelectView?.(view);
    dismiss();
  }

  function countFor(id: SmartListId): number | undefined {
    const value = counts[id];
    return value > 0 ? value : undefined;
  }

  function beginGesture(source: 'touch' | 'pointer', x: number, y: number): void {
    if (!open || gestureSource !== null) return;
    gestureSource = source;
    if (source === 'pointer') {
      pointerDragActive = true;
    }
    startX = x;
    startY = y;
    horizontalLocked = false;
    dragging = false;
    dragOffsetX = 0;
  }

  function moveGesture(source: 'touch' | 'pointer', x: number, y: number): void {
    if (gestureSource !== source) return;
    const dx = x - startX;
    const dy = y - startY;

    if (!horizontalLocked) {
      if (Math.abs(dy) > 12 && Math.abs(dy) > Math.abs(dx) * 1.35) {
        gestureSource = null;
        pointerDragActive = false;
        dragging = false;
        dragOffsetX = 0;
        return;
      }
      if (dx < -6) {
        horizontalLocked = true;
        dragging = true;
      } else {
        return;
      }
    }

    dragOffsetX = Math.max(-320, Math.min(0, dx));
  }

  function endGesture(source: 'touch' | 'pointer', x?: number): void {
    if (gestureSource !== source) return;
    const finalDx = typeof x === 'number' ? Math.min(0, x - startX) : dragOffsetX;
    gestureSource = null;
    pointerDragActive = false;
    horizontalLocked = false;
    dragging = false;

    if (finalDx <= -SWIPE_CLOSE_THRESHOLD) {
      dismiss();
    } else {
      dragOffsetX = 0;
    }
  }

  function cancelGesture(): void {
    gestureSource = null;
    pointerDragActive = false;
    horizontalLocked = false;
    dragging = false;
    dragOffsetX = 0;
  }

  function onTouchStart(event: TouchEvent): void {
    if (event.touches.length !== 1) return;
    const touch = event.touches[0];
    beginGesture('touch', touch.clientX, touch.clientY);
  }

  function onTouchMove(event: TouchEvent): void {
    if (event.touches.length !== 1) return;
    const touch = event.touches[0];
    moveGesture('touch', touch.clientX, touch.clientY);
  }

  function onTouchEnd(event: TouchEvent): void {
    const touch = event.changedTouches[0];
    endGesture('touch', touch?.clientX);
  }

  function onPointerDown(event: PointerEvent): void {
    if (event.pointerType === 'touch') return;
    beginGesture('pointer', event.clientX, event.clientY);
  }

  function onPointerMove(event: PointerEvent): void {
    if (event.pointerType === 'touch') return;
    moveGesture('pointer', event.clientX, event.clientY);
  }

  function onPointerUp(event: PointerEvent): void {
    if (event.pointerType === 'touch') return;
    endGesture('pointer', event.clientX);
  }

  $effect(() => {
    if (!pointerDragActive || typeof window === 'undefined') return;

    const handleWindowPointerMove = (event: PointerEvent) => {
      if (event.pointerType === 'touch') return;
      moveGesture('pointer', event.clientX, event.clientY);
    };
    const handleWindowPointerUp = (event: PointerEvent) => {
      if (event.pointerType === 'touch') return;
      endGesture('pointer', event.clientX);
    };
    const handleWindowPointerCancel = () => {
      cancelGesture();
    };

    window.addEventListener('pointermove', handleWindowPointerMove);
    window.addEventListener('pointerup', handleWindowPointerUp);
    window.addEventListener('pointercancel', handleWindowPointerCancel);

    return () => {
      window.removeEventListener('pointermove', handleWindowPointerMove);
      window.removeEventListener('pointerup', handleWindowPointerUp);
      window.removeEventListener('pointercancel', handleWindowPointerCancel);
    };
  });

  $effect(() => {
    if (!open || typeof document === 'undefined') {
      dragOffsetX = 0;
      dragging = false;
      pointerDragActive = false;
      gestureSource = null;
      return;
    }

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        dismiss();
      }
    };

    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('keydown', onKeyDown, true);
    };
  });
</script>

{#if open}
  <button
    type="button"
    class="drawer-scrim"
    data-testid="mobile-drawer-backdrop"
    aria-label="Close navigation drawer"
    onclick={dismiss}
  ></button>

  <div
    class="mobile-drawer"
    class:is-dragging={dragging}
    style={`transform: translateX(${dragOffsetX}px);`}
    role="dialog"
    tabindex="-1"
    aria-modal="true"
    aria-label="Lists navigation"
    data-testid="mobile-lists-drawer"
    data-drag-offset={Math.round(dragOffsetX)}
    ontouchstart={onTouchStart}
    ontouchmove={onTouchMove}
    ontouchend={onTouchEnd}
    ontouchcancel={cancelGesture}
    onpointerdown={onPointerDown}
    onpointermove={onPointerMove}
    onpointerup={onPointerUp}
    onpointercancel={cancelGesture}
  >
    <div class="drawer-top">
      <button
        type="button"
        class="drawer-search-btn"
        data-testid="drawer-quick-find"
        onclick={() => {
          dismiss();
          onOpenSearch?.();
        }}
      >
        <Icon name="search" size={16} />
        <span>Quick Find</span>
      </button>
    </div>

    <nav class="drawer-scroll" aria-label="Lists and projects">
      {#each MOBILE_SMART_LISTS as item (item.id)}
        <button
          type="button"
          class="drawer-nav-row"
          class:active={activeView === item.id}
          data-testid={`drawer-nav-${item.id}`}
          onclick={() => selectAndClose(item.id)}
        >
          <Icon name={item.icon} size={18} />
          <span class="drawer-label">{item.label}</span>
          {#if countFor(item.id) !== undefined}
            <span class="drawer-count">{countFor(item.id)}</span>
          {/if}
        </button>
      {/each}

      {#if areas.length > 0 || standaloneProjects.length > 0}
        <div class="drawer-divider"></div>
      {/if}

      {#each areas as area (area.id)}
        {@const collapsed = isAreaCollapsed(area.id)}
        {@const areaProjects = projectsForArea(area.id)}
        <div class="drawer-area-group" data-testid={`drawer-area-${area.id}`}>
          <button
            type="button"
            class="drawer-nav-row drawer-area-row"
            data-testid={`drawer-area-toggle-${area.id}`}
            aria-expanded={!collapsed}
            onclick={() => handleToggleArea(area.id)}
          >
            <Icon name="folder" size={17} />
            <span class="drawer-label">{area.name}</span>
            <span class="drawer-chevron" aria-hidden="true">{collapsed ? '▸' : '▾'}</span>
          </button>

          {#if !collapsed}
            <div class="drawer-area-projects">
              {#each areaProjects as project (project.id)}
                <button
                  type="button"
                  class="drawer-nav-row drawer-project-row"
                  class:active={activeView === `project:${project.id}`}
                  data-testid={`drawer-project-${project.id}`}
                  onclick={() => selectAndClose(`project:${project.id}`)}
                >
                  <ProgressPie value={project.progress} size={17} />
                  <span class="drawer-label">{project.name}</span>
                  <span class="drawer-count">{Math.round(project.progress * 100)}%</span>
                </button>
              {/each}
            </div>
          {/if}
        </div>
      {/each}

      {#if standaloneProjects.length > 0}
        <div class="drawer-section-label">Projects</div>
        {#each standaloneProjects as project (project.id)}
          <button
            type="button"
            class="drawer-nav-row"
            class:active={activeView === `project:${project.id}`}
            data-testid={`drawer-project-${project.id}`}
            onclick={() => selectAndClose(`project:${project.id}`)}
          >
            <ProgressPie value={project.progress} size={17} />
            <span class="drawer-label">{project.name}</span>
            <span class="drawer-count">{Math.round(project.progress * 100)}%</span>
          </button>
        {/each}
      {/if}

      <div class="drawer-divider"></div>

      <button
        type="button"
        class="drawer-nav-row"
        class:active={activeView === 'trash'}
        data-testid="drawer-nav-trash"
        onclick={() => selectAndClose('trash')}
      >
        <Icon name="trash" size={18} />
        <span class="drawer-label">Trash</span>
        {#if countFor('trash') !== undefined}
          <span class="drawer-count">{countFor('trash')}</span>
        {/if}
      </button>

      {#if onCreateProject && onCreateArea}
        <div class="drawer-divider"></div>
        {#if creatorOpen}
          <InlineListCreator
            open={creatorOpen}
            areas={areas.map((a) => ({
              id: a.id,
              name: a.name,
              tag_ids: [],
              created_at: 0,
              updated_at: 0,
              created_by: '',
              updated_by: '',
              order_key: '',
            }))}
            onCreateProject={async (payload) => {
              await onCreateProject(payload);
              dismiss();
            }}
            onCreateArea={async (payload) => {
              await onCreateArea(payload);
              dismiss();
            }}
            onCancel={() => (creatorOpen = false)}
          />
        {:else}
          <button
            type="button"
            class="drawer-nav-row"
            data-testid="drawer-new-list-trigger"
            onclick={() => (creatorOpen = true)}
          >
            <Icon name="plus" size={17} />
            <span class="drawer-label">New List</span>
          </button>
        {/if}
      {/if}
    </nav>

    <div class="drawer-foot">
      <button
        type="button"
        class="drawer-foot-btn"
        data-testid="drawer-theme-toggle"
        aria-label="Toggle theme"
        onclick={() => onToggleTheme?.()}
      >
        <Icon name={theme.resolved === 'graphite' ? 'sun' : 'moon-theme'} size={17} />
        <span>{theme.resolved === 'graphite' ? 'Paper' : 'Dark'}</span>
      </button>

      <div class="drawer-foot-actions">
        {#if onOpenManageTags}
          <button
            type="button"
            class="drawer-icon-btn"
            data-testid="drawer-tags-btn"
            aria-label="Manage tags"
            onclick={() => {
              dismiss();
              onOpenManageTags?.();
            }}
          >
            <Icon name="tag" size={17} />
          </button>
        {/if}
        <button
          type="button"
          class="drawer-icon-btn"
          data-testid="drawer-shortcuts-btn"
          aria-label="Keyboard shortcuts"
          onclick={() => {
            dismiss();
            onOpenShortcuts?.();
          }}
        >
          <Icon name="help" size={17} />
        </button>
        <button
          type="button"
          class="drawer-icon-btn"
          data-testid="drawer-prefs-btn"
          aria-label="Preferences"
          onclick={() => {
            dismiss();
            onOpenPreferences?.();
          }}
        >
          <Icon name="sliders" size={17} />
        </button>
      </div>
    </div>
  </div>
{/if}

<style>
  .drawer-scrim {
    position: fixed;
    inset: 0;
    z-index: var(--z-drawer-scrim);
    border: 0;
    border-radius: 0;
    padding: 0;
    background: rgba(15, 23, 42, 0.42);
    backdrop-filter: blur(3px);
    -webkit-backdrop-filter: blur(3px);
  }

  .mobile-drawer {
    position: fixed;
    left: 0;
    top: 0;
    bottom: 0;
    width: min(82vw, 308px);
    z-index: var(--z-drawer);
    background: var(--rail);
    border-right: 1px solid var(--rail-border);
    border-radius: 0 20px 20px 0;
    box-shadow: 14px 0 42px rgba(15, 23, 42, 0.24);
    padding: calc(14px + env(safe-area-inset-top, 0px)) 14px
      calc(14px + env(safe-area-inset-bottom, 0px));
    display: flex;
    flex-direction: column;
    gap: 10px;
    touch-action: pan-y;
    transition: transform 0.22s cubic-bezier(0.22, 1, 0.36, 1);
  }

  .mobile-drawer.is-dragging {
    transition: none;
  }

  .drawer-top {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: none;
  }

  .drawer-search-btn {
    flex: 1;
    min-height: 42px;
    padding: 8px 12px;
    border-radius: 11px;
    background: var(--card);
    border: 1px solid var(--rail-border);
    color: var(--muted);
    font-size: 14px;
    font-weight: 500;
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .drawer-search-btn:active {
    background: var(--rail-hover);
  }

  .drawer-scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: 2px;
    scrollbar-width: none;
  }

  .drawer-scroll::-webkit-scrollbar {
    display: none;
  }

  .drawer-nav-row {
    width: 100%;
    min-height: 42px;
    padding: 8px 11px;
    border-radius: 10px;
    font-size: 14.5px;
    font-weight: 520;
    color: var(--ink-soft);
    display: flex;
    align-items: center;
    gap: 10px;
    text-align: left;
    flex: none;
    transition: background 0.12s ease;
  }

  .drawer-nav-row:active {
    background: var(--rail-hover);
  }

  .drawer-nav-row.active {
    background: var(--rail-active);
    color: var(--ink);
    font-weight: 600;
  }

  .drawer-area-row {
    font-weight: 620;
    color: var(--ink);
  }

  .drawer-area-projects {
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding-left: 14px;
  }

  .drawer-project-row {
    font-size: 14px;
  }

  .drawer-label {
    flex: 1;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .drawer-count {
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
    font-variant-numeric: tabular-nums;
  }

  .drawer-chevron {
    font-size: 12px;
    color: var(--muted);
    flex: none;
  }

  .drawer-divider {
    height: 1px;
    background: var(--rail-border);
    margin: 6px 4px;
    flex: none;
  }

  .drawer-section-label {
    padding: 4px 11px 2px;
    font-size: 11px;
    font-weight: 680;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--muted-faint);
  }

  .drawer-foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding-top: 10px;
    border-top: 1px solid var(--rail-border);
    flex: none;
  }

  .drawer-foot-btn {
    min-height: 38px;
    padding: 6px 11px;
    border-radius: 9px;
    font-size: 13.5px;
    font-weight: 560;
    color: var(--ink-soft);
    display: inline-flex;
    align-items: center;
    gap: 7px;
  }

  .drawer-foot-btn:active,
  .drawer-icon-btn:active {
    background: var(--rail-hover);
  }

  .drawer-foot-actions {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }

  .drawer-icon-btn {
    min-width: 38px;
    min-height: 38px;
    border-radius: 9px;
    display: inline-grid;
    place-items: center;
    color: var(--ink-soft);
  }
</style>
