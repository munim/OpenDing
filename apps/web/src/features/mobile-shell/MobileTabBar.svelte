<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';
  import type { MobileViewId } from './types';

  interface Props {
    activeView: MobileViewId;
    inboxCount?: number;
    todayCount?: number;
    drawerOpen?: boolean;
    isEditingTask?: boolean;
    onSelectView?: (view: 'inbox' | 'today' | 'upcoming') => void;
    onQuickEntry?: () => void;
    onOpenLists?: () => void;
  }

  let {
    activeView,
    inboxCount = 0,
    todayCount = 0,
    drawerOpen = false,
    isEditingTask = false,
    onSelectView,
    onQuickEntry,
    onOpenLists,
  }: Props = $props();

  const isListsActive = $derived(
    drawerOpen ||
      (activeView !== 'inbox' && activeView !== 'today' && activeView !== 'upcoming'),
  );

  $effect(() => {
    if (typeof document === 'undefined') return;
    document.body.classList.toggle('is-editing-task', isEditingTask);
    return () => {
      document.body.classList.remove('is-editing-task');
    };
  });
</script>

{#if !isEditingTask}
  <nav
    class="mobile-tabbar"
    data-testid="mobile-tabbar"
    aria-label="Mobile navigation"
  >
    <button
      type="button"
      class="mtab-btn"
      class:active={activeView === 'inbox' && !drawerOpen}
      data-testid="mtab-inbox"
      aria-current={activeView === 'inbox' && !drawerOpen ? 'page' : undefined}
      onclick={() => onSelectView?.('inbox')}
    >
      <Icon name="inbox" size={20} />
      <span>Inbox</span>
      {#if inboxCount > 0}
        <span class="mtab-badge" data-testid="mbadge-inbox">{inboxCount}</span>
      {/if}
    </button>

    <button
      type="button"
      class="mtab-btn"
      class:active={activeView === 'today' && !drawerOpen}
      data-testid="mtab-today"
      aria-current={activeView === 'today' && !drawerOpen ? 'page' : undefined}
      onclick={() => onSelectView?.('today')}
    >
      <Icon name="star" size={20} />
      <span>Today</span>
      {#if todayCount > 0}
        <span class="mtab-badge" data-testid="mbadge-today">{todayCount}</span>
      {/if}
    </button>

    <button
      type="button"
      class="mtab-add-btn"
      data-testid="mtab-add"
      aria-label="New task"
      onclick={() => onQuickEntry?.()}
    >
      <Icon name="plus" size={20} strokeWidth={1.9} />
    </button>

    <button
      type="button"
      class="mtab-btn"
      class:active={activeView === 'upcoming' && !drawerOpen}
      data-testid="mtab-upcoming"
      aria-current={activeView === 'upcoming' && !drawerOpen ? 'page' : undefined}
      onclick={() => onSelectView?.('upcoming')}
    >
      <Icon name="calendar" size={20} />
      <span>Upcoming</span>
    </button>

    <button
      type="button"
      class="mtab-btn"
      class:active={isListsActive}
      data-testid="mtab-lists"
      aria-expanded={drawerOpen}
      onclick={() => onOpenLists?.()}
    >
      <Icon name="menu" size={20} />
      <span>Lists</span>
    </button>
  </nav>
{/if}

<style>
  .mobile-tabbar {
    display: grid;
    grid-template-columns: 1fr 1fr auto 1fr 1fr;
    align-items: center;
    gap: 2px;
    position: fixed;
    left: 0;
    right: 0;
    bottom: 0;
    z-index: var(--z-dock);
    background: color-mix(in srgb, var(--paper) 94%, transparent);
    backdrop-filter: blur(20px);
    -webkit-backdrop-filter: blur(20px);
    border-top: 1px solid var(--rail-border);
    padding: 5px 8px calc(7px + env(safe-area-inset-bottom, 0px));
    box-shadow: 0 -6px 20px -10px rgba(15, 23, 42, 0.12);
  }

  .mtab-btn {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 2.5px;
    padding: 4px 2px;
    border-radius: 10px;
    color: var(--muted);
    font-size: 10px;
    font-weight: 620;
    position: relative;
    min-height: 44px;
    transition:
      transform 0.12s ease,
      color 0.12s ease;
  }

  .mtab-btn:active {
    transform: scale(0.96);
    background: var(--row-hover);
  }

  .mtab-btn.active {
    color: var(--accent);
    background: transparent;
  }

  .mtab-add-btn {
    width: 46px;
    height: 38px;
    min-height: 38px;
    margin: 0 4px;
    border-radius: 13px;
    background: var(--accent);
    color: var(--accent-ink);
    display: inline-grid;
    place-items: center;
    box-shadow: 0 4px 14px -2px rgba(37, 99, 235, 0.42);
    transition: transform 0.12s ease;
  }

  .mtab-add-btn:active {
    transform: scale(0.94);
  }

  .mtab-badge {
    position: absolute;
    top: 2px;
    right: calc(50% - 19px);
    min-width: 15px;
    height: 15px;
    padding: 0 4px;
    border-radius: 999px;
    background: var(--accent);
    color: var(--accent-ink);
    font-size: 9.5px;
    font-weight: 700;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    line-height: 1;
  }

  :global(body.is-editing-task) .mobile-tabbar {
    display: none;
  }
</style>
