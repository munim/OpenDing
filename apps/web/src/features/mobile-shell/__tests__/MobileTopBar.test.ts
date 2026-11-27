import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import MobileTopBar from '../MobileTopBar.svelte';

describe('MobileTopBar', () => {
  it('renders drawer button, scroll-revealed title, and right action buttons', async () => {
    const onOpenDrawer = vi.fn();
    const onOpenSearch = vi.fn();
    const onToggleTags = vi.fn();
    const onOpenOptions = vi.fn();

    render(MobileTopBar, {
      props: {
        title: 'Today',
        scrolled: false,
        titleRevealed: false,
        tagsOpen: false,
        hasActiveTagFilter: false,
        onOpenDrawer,
        onOpenSearch,
        onToggleTags,
        onOpenOptions,
      },
    });

    const titleEl = screen.getByTestId('mob-top-title');
    expect(titleEl).toHaveTextContent('Today');
    expect(titleEl).not.toHaveClass('revealed');
    expect(screen.queryByTestId('mob-tag-dot')).not.toBeInTheDocument();

    await fireEvent.click(screen.getByTestId('mobile-menu'));
    expect(onOpenDrawer).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('mob-search-btn'));
    expect(onOpenSearch).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('mob-filter-btn'));
    expect(onToggleTags).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('mob-more-btn'));
    expect(onOpenOptions).toHaveBeenCalledTimes(1);
  });

  it('reveals title when scrolled past header and shows blue dot when tag filter is active', () => {
    render(MobileTopBar, {
      props: {
        title: 'Web Foundation',
        scrolled: true,
        titleRevealed: true,
        tagsOpen: true,
        hasActiveTagFilter: true,
      },
    });

    expect(screen.getByTestId('mobile-topbar')).toHaveClass('is-scrolled');
    expect(screen.getByTestId('mob-top-title')).toHaveClass('revealed');
    expect(screen.getByTestId('mob-filter-btn')).toHaveClass('has-active');
    expect(screen.getByTestId('mob-tag-dot')).toBeInTheDocument();
  });

  it('uses IntersectionObserver to reveal title when observed header leaves viewport', async () => {
    const holder: { cb: ((entries: IntersectionObserverEntry[]) => void) | null } = { cb: null };
    const observe = vi.fn();
    const disconnect = vi.fn();

    class MockIntersectionObserver {
      constructor(cb: (entries: IntersectionObserverEntry[]) => void) {
        holder.cb = cb;
      }
      observe = observe;
      disconnect = disconnect;
      unobserve = vi.fn();
    }

    const original = globalThis.IntersectionObserver;
    vi.stubGlobal('IntersectionObserver', MockIntersectionObserver);

    try {
      const target = document.createElement('div');
      render(MobileTopBar, {
        props: {
          title: 'Today',
          observeTarget: target,
        },
      });

      expect(observe).toHaveBeenCalledWith(target);
      expect(screen.getByTestId('mob-top-title')).not.toHaveClass('revealed');

      holder.cb?.([{ isIntersecting: false } as IntersectionObserverEntry]);
      await vi.waitFor(() => {
        expect(screen.getByTestId('mob-top-title')).toHaveClass('revealed');
      });
    } finally {
      vi.stubGlobal('IntersectionObserver', original);
    }
  });
});
