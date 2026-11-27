import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import MobileListsDrawer from '../MobileListsDrawer.svelte';

const BASE_PROPS = {
  open: true,
  activeView: 'today' as const,
  counts: {
    inbox: 3,
    today: 5,
    upcoming: 2,
    anytime: 4,
    someday: 1,
    logbook: 8,
    trash: 1,
  },
  areas: [
    { id: 'a-work', name: 'Work' },
    { id: 'a-life', name: 'Personal' },
  ],
  projects: [
    { id: 'p-1', name: 'Mobile Shell', progress: 0.6, areaId: 'a-work' },
    { id: 'p-2', name: 'Home Renovation', progress: 0.25, areaId: 'a-life' },
    { id: 'p-done', name: 'Archived Launch', progress: 1, areaId: 'a-work', completed: true },
  ],
};

describe('MobileListsDrawer', () => {
  it('renders smart lists, collapsible areas with active ProgressPie projects, Trash, and footer actions', async () => {
    const onSelectView = vi.fn();
    const onToggleTheme = vi.fn();
    const onOpenPreferences = vi.fn();
    const onOpenShortcuts = vi.fn();

    render(MobileListsDrawer, {
      props: {
        ...BASE_PROPS,
        onSelectView,
        onToggleTheme,
        onOpenPreferences,
        onOpenShortcuts,
      },
    });

    // All required lists present with 42px touch nav rows
    const drawer = screen.getByTestId('mobile-lists-drawer');
    expect(drawer).toBeInTheDocument();
    expect(screen.getByTestId('drawer-nav-inbox')).toHaveClass('drawer-nav-row');
    expect(screen.getByTestId('drawer-nav-today')).toHaveClass('active');
    expect(screen.getByTestId('drawer-nav-upcoming')).toBeInTheDocument();
    expect(screen.getByTestId('drawer-nav-anytime')).toBeInTheDocument();
    expect(screen.getByTestId('drawer-nav-someday')).toBeInTheDocument();
    expect(screen.getByTestId('drawer-nav-logbook')).toBeInTheDocument();
    expect(screen.getByTestId('drawer-nav-trash')).toBeInTheDocument();

    // Active projects render ProgressPie; completed projects are excluded
    const projRow = screen.getByTestId('drawer-project-p-1');
    expect(projRow.querySelector('svg.progress-pie')).toBeInTheDocument();
    expect(screen.queryByTestId('drawer-project-p-done')).not.toBeInTheDocument();

    // Collapsible area hides/restores its child projects
    const areaToggle = screen.getByTestId('drawer-area-toggle-a-work');
    expect(areaToggle).toHaveAttribute('aria-expanded', 'true');
    await fireEvent.click(areaToggle);
    expect(areaToggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByTestId('drawer-project-p-1')).not.toBeInTheDocument();
    await fireEvent.click(areaToggle);
    expect(screen.getByTestId('drawer-project-p-1')).toBeInTheDocument();

    // Footer triggers
    await fireEvent.click(screen.getByTestId('drawer-theme-toggle'));
    expect(onToggleTheme).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('drawer-shortcuts-btn'));
    expect(onOpenShortcuts).toHaveBeenCalledTimes(1);
  });

  it('tracks swipe-left gesture translateX and dismisses past threshold, snapping back below threshold', async () => {
    const onClose = vi.fn();

    render(MobileListsDrawer, {
      props: {
        ...BASE_PROPS,
        onClose,
      },
    });

    const drawer = screen.getByTestId('mobile-lists-drawer');

    // Short swipe (-30px) stays open and snaps back
    await fireEvent.touchStart(drawer, { touches: [{ clientX: 220, clientY: 160 }] });
    await fireEvent.touchMove(drawer, { touches: [{ clientX: 190, clientY: 162 }] });
    expect(drawer).toHaveAttribute('data-drag-offset', '-30');
    await fireEvent.touchEnd(drawer, { changedTouches: [{ clientX: 190, clientY: 162 }] });

    expect(screen.getByTestId('mobile-lists-drawer')).toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();

    // Swipe-left beyond threshold (-90px <= -56px) dismisses drawer
    await fireEvent.touchStart(drawer, { touches: [{ clientX: 240, clientY: 160 }] });
    await fireEvent.touchMove(drawer, { touches: [{ clientX: 150, clientY: 164 }] });
    expect(drawer).toHaveAttribute('data-drag-offset', '-90');
    await fireEvent.touchEnd(drawer, { changedTouches: [{ clientX: 150, clientY: 164 }] });

    expect(screen.queryByTestId('mobile-lists-drawer')).not.toBeInTheDocument();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('recovers cleanly when a pointer drag is released on window outside the drawer', async () => {
    const onClose = vi.fn();

    render(MobileListsDrawer, {
      props: { ...BASE_PROPS, onClose },
    });

    const drawer = screen.getByTestId('mobile-lists-drawer');

    // Start drag on drawer, move, then release on window (short drag -> snaps back)
    await fireEvent.pointerDown(drawer, { pointerType: 'mouse', clientX: 220, clientY: 160 });
    await fireEvent.pointerMove(window, { pointerType: 'mouse', clientX: 190, clientY: 160 });
    expect(drawer).toHaveAttribute('data-drag-offset', '-30');
    await fireEvent.pointerUp(window, { pointerType: 'mouse', clientX: 190, clientY: 160 });

    expect(drawer).toHaveAttribute('data-drag-offset', '0');
    expect(drawer).not.toHaveClass('is-dragging');
    expect(onClose).not.toHaveBeenCalled();

    // Long pointer drag released on window dismisses drawer
    await fireEvent.pointerDown(drawer, { pointerType: 'mouse', clientX: 240, clientY: 160 });
    await fireEvent.pointerMove(window, { pointerType: 'mouse', clientX: 140, clientY: 160 });
    await fireEvent.pointerUp(window, { pointerType: 'mouse', clientX: 140, clientY: 160 });

    expect(screen.queryByTestId('mobile-lists-drawer')).not.toBeInTheDocument();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('dismisses on Escape key and backdrop click', async () => {
    const onClose = vi.fn();
    const { rerender } = render(MobileListsDrawer, {
      props: { ...BASE_PROPS, onClose },
    });

    await fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByTestId('mobile-lists-drawer')).not.toBeInTheDocument();
    expect(onClose).toHaveBeenCalledTimes(1);

    await rerender({ ...BASE_PROPS, open: true, onClose });
    await fireEvent.click(screen.getByTestId('mobile-drawer-backdrop'));
    expect(screen.queryByTestId('mobile-lists-drawer')).not.toBeInTheDocument();
    expect(onClose).toHaveBeenCalledTimes(2);
  });
});
