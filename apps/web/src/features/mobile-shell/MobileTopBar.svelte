<script lang="ts">
  import Icon from '../../lib/icons/Icon.svelte';

  interface Props {
    title: string;
    scrolled?: boolean;
    titleRevealed?: boolean;
    observeTarget?: HTMLElement | null;
    scrollRoot?: HTMLElement | null;
    tagsOpen?: boolean;
    hasActiveTagFilter?: boolean;
    onOpenDrawer?: () => void;
    onOpenSearch?: (anchor: HTMLElement | null) => void;
    onToggleTags?: () => void;
    onOpenOptions?: (anchor: HTMLElement | null) => void;
  }

  let {
    title,
    scrolled = false,
    titleRevealed = false,
    observeTarget = null,
    scrollRoot = null,
    tagsOpen = false,
    hasActiveTagFilter = false,
    onOpenDrawer,
    onOpenSearch,
    onToggleTags,
    onOpenOptions,
  }: Props = $props();

  let observedHidden = $state(false);

  const showTitle = $derived(titleRevealed || observedHidden);
  const showBorder = $derived(scrolled || observedHidden);

  $effect(() => {
    if (!observeTarget || typeof IntersectionObserver === 'undefined') {
      observedHidden = false;
      return;
    }

    const observer = new IntersectionObserver(
      (entries) => {
        const entry = entries[0];
        if (!entry) return;
        observedHidden = !entry.isIntersecting;
      },
      {
        root: scrollRoot ?? null,
        threshold: 0.05,
      },
    );

    observer.observe(observeTarget);
    return () => {
      observer.disconnect();
      observedHidden = false;
    };
  });
</script>

<header
  class="mobile-topbar"
  class:is-scrolled={showBorder}
  data-testid="mobile-topbar"
>
  <button
    type="button"
    class="mobile-menu-btn"
    data-testid="mobile-menu"
    aria-label="Open navigation menu"
    onclick={() => onOpenDrawer?.()}
  >
    <Icon name="menu" size={18} />
  </button>

  <span
    class="mob-top-title"
    class:revealed={showTitle}
    data-testid="mob-top-title"
    aria-hidden={!showTitle}
  >
    {title}
  </span>

  <div class="mob-top-actions">
    <button
      type="button"
      class="mob-top-btn"
      data-testid="mob-search-btn"
      aria-label="Search"
      onclick={(event) => onOpenSearch?.(event.currentTarget)}
    >
      <Icon name="search" size={17} />
    </button>

    <button
      type="button"
      class="mob-top-btn"
      class:has-active={tagsOpen || hasActiveTagFilter}
      data-testid="mob-filter-btn"
      aria-label="Filter by tag"
      aria-pressed={tagsOpen || hasActiveTagFilter}
      onclick={() => onToggleTags?.()}
    >
      <Icon name="tag" size={16} />
      {#if hasActiveTagFilter}
        <span class="mob-dot" data-testid="mob-tag-dot" aria-hidden="true"></span>
      {/if}
    </button>

    <button
      type="button"
      class="mob-top-btn"
      data-testid="mob-more-btn"
      aria-label="View options"
      onclick={(event) => onOpenOptions?.(event.currentTarget)}
    >
      <Icon name="more-dots" size={17} />
    </button>
  </div>
</header>

<style>
  .mobile-topbar {
    display: flex;
    align-items: center;
    gap: 6px;
    height: var(--mobile-topbar-height, 44px);
    min-height: 44px;
    padding: 0 12px;
    position: sticky;
    top: 0;
    z-index: var(--z-sticky);
    background: color-mix(in srgb, var(--paper) 92%, transparent);
    backdrop-filter: blur(16px);
    -webkit-backdrop-filter: blur(16px);
    border-bottom: 1px solid transparent;
    transition: border-color 0.14s ease;
  }

  .mobile-topbar.is-scrolled {
    border-bottom-color: var(--line);
  }

  .mobile-menu-btn {
    display: inline-grid;
    place-items: center;
    width: 34px;
    height: 34px;
    min-width: 34px;
    min-height: 34px;
    padding: 0;
    border-radius: 10px;
    color: var(--ink-soft);
    flex: none;
    transition:
      transform 0.12s ease,
      background 0.12s ease;
  }

  .mobile-menu-btn:active {
    transform: scale(0.95);
    background: var(--row-hover);
  }

  .mob-top-title {
    flex: 1 1 auto;
    min-width: 0;
    font-size: 15px;
    font-weight: 680;
    color: var(--ink);
    letter-spacing: -0.015em;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    opacity: 0;
    transform: translateY(2px);
    pointer-events: none;
    transition:
      opacity 0.15s ease,
      transform 0.15s ease;
  }

  .mob-top-title.revealed {
    opacity: 1;
    transform: translateY(0);
    pointer-events: auto;
  }

  .mob-top-actions {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    margin-left: auto;
    flex: none;
  }

  .mob-top-btn {
    width: 34px;
    height: 34px;
    min-width: 34px;
    min-height: 34px;
    padding: 0;
    border-radius: 10px;
    display: inline-grid;
    place-items: center;
    color: var(--ink-soft);
    position: relative;
    flex: none;
    transition:
      transform 0.12s ease,
      background 0.12s ease,
      color 0.12s ease;
  }

  .mob-top-btn:active {
    transform: scale(0.95);
    background: var(--row-hover);
  }

  .mob-top-btn.has-active {
    color: var(--accent);
    background: var(--accent-soft);
  }

  .mob-dot {
    position: absolute;
    top: 5px;
    right: 5px;
    width: 6px;
    height: 6px;
    border-radius: 999px;
    background: var(--accent);
  }
</style>
