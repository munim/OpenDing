import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import MobileTabBar from '../MobileTabBar.svelte';

describe('MobileTabBar', () => {
  afterEach(() => {
    document.body.classList.remove('is-editing-task');
  });

  it('renders 5 slots with live Inbox and Today badges and triggers callbacks', async () => {
    const onSelectView = vi.fn();
    const onQuickEntry = vi.fn();
    const onOpenLists = vi.fn();

    render(MobileTabBar, {
      props: {
        activeView: 'today',
        inboxCount: 4,
        todayCount: 7,
        drawerOpen: false,
        isEditingTask: false,
        onSelectView,
        onQuickEntry,
        onOpenLists,
      },
    });

    const tabbar = screen.getByTestId('mobile-tabbar');
    expect(tabbar.querySelectorAll('button')).toHaveLength(5);

    expect(screen.getByTestId('mbadge-inbox')).toHaveTextContent('4');
    expect(screen.getByTestId('mbadge-today')).toHaveTextContent('7');
    expect(screen.getByTestId('mtab-today')).toHaveClass('active');

    await fireEvent.click(screen.getByTestId('mtab-inbox'));
    expect(onSelectView).toHaveBeenCalledWith('inbox');

    await fireEvent.click(screen.getByTestId('mtab-upcoming'));
    expect(onSelectView).toHaveBeenCalledWith('upcoming');

    await fireEvent.click(screen.getByTestId('mtab-add'));
    expect(onQuickEntry).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('mtab-lists'));
    expect(onOpenLists).toHaveBeenCalledTimes(1);
  });

  it('omits zero-count badges and highlights Lists when viewing a project or drawer is open', () => {
    render(MobileTabBar, {
      props: {
        activeView: 'project:p-shell',
        inboxCount: 0,
        todayCount: 0,
        drawerOpen: false,
      },
    });

    expect(screen.queryByTestId('mbadge-inbox')).not.toBeInTheDocument();
    expect(screen.queryByTestId('mbadge-today')).not.toBeInTheDocument();
    expect(screen.getByTestId('mtab-lists')).toHaveClass('active');
    expect(screen.getByTestId('mtab-today')).not.toHaveClass('active');
  });

  it('auto-hides while editing a task and syncs body.is-editing-task', async () => {
    const { rerender } = render(MobileTabBar, {
      props: {
        activeView: 'today',
        isEditingTask: false,
      },
    });

    expect(screen.getByTestId('mobile-tabbar')).toBeInTheDocument();
    expect(document.body.classList.contains('is-editing-task')).toBe(false);

    await rerender({ activeView: 'today', isEditingTask: true });

    expect(screen.queryByTestId('mobile-tabbar')).not.toBeInTheDocument();
    expect(document.body.classList.contains('is-editing-task')).toBe(true);

    await rerender({ activeView: 'today', isEditingTask: false });

    expect(screen.getByTestId('mobile-tabbar')).toBeInTheDocument();
    expect(document.body.classList.contains('is-editing-task')).toBe(false);
  });
});
