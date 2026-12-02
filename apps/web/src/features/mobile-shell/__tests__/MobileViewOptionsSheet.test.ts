import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { overdueStyle } from '../../../lib/ui/overdueStyle.svelte';
import { viewport } from '../../../lib/ui/viewport.svelte';
import MobileViewOptionsSheet from '../MobileViewOptionsSheet.svelte';

describe('MobileViewOptionsSheet', () => {
  afterEach(() => {
    viewport.setForTest(1360);
    overdueStyle.setStyle('checkbox');
  });

  it('renders Today context toggles and invokes toggle handlers', async () => {
    viewport.setForTest(390);
    const onToggleGroupByProject = vi.fn();
    const onToggleLogMode = vi.fn();
    const onToggleSelectMode = vi.fn();
    const onToggleCalendar = vi.fn();

    const { rerender } = render(MobileViewOptionsSheet, {
      props: {
        open: true,
        activeView: 'today',
        options: {
          groupByProject: false,
          logMode: 'manual',
          selectMode: false,
          calendarVisible: true,
        },
        onToggleGroupByProject,
        onToggleLogMode,
        onToggleSelectMode,
        onToggleCalendar,
      },
    });

    expect(screen.getByTestId('options-surface')).toHaveAttribute('data-surface-mode', 'sheet');
    expect(screen.getByTestId('mopt-group-project')).toHaveTextContent('Group by project');
    expect(screen.getByTestId('mopt-log-mode')).toHaveTextContent('Manual Logging');
    expect(screen.getByTestId('mopt-calendar')).toHaveTextContent('Hide Calendar');
    expect(screen.getByTestId('mopt-select-mode')).toHaveTextContent('Select Multiple Tasks');

    await fireEvent.click(screen.getByTestId('mopt-group-project'));
    expect(onToggleGroupByProject).toHaveBeenCalledTimes(1);

    await rerender({
      open: true,
      activeView: 'today',
      options: {
        groupByProject: true,
        logMode: 'immediate',
        selectMode: false,
        calendarVisible: false,
      },
      onToggleGroupByProject,
      onToggleLogMode,
      onToggleSelectMode,
      onToggleCalendar,
    });

    expect(screen.getByTestId('mopt-log-mode')).toHaveTextContent('Log Completed');
    expect(screen.getByTestId('mopt-calendar')).toHaveTextContent('Show Calendar');

    await fireEvent.click(screen.getByTestId('mopt-log-mode'));
    expect(onToggleLogMode).toHaveBeenCalledTimes(1);

    await rerender({
      open: true,
      activeView: 'today',
      options: {
        groupByProject: true,
        logMode: 'immediate',
        selectMode: false,
        calendarVisible: false,
      },
      onToggleGroupByProject,
      onToggleLogMode,
      onToggleSelectMode,
      onToggleCalendar,
    });
    await fireEvent.click(screen.getByTestId('mopt-calendar'));
    expect(onToggleCalendar).toHaveBeenCalledTimes(1);

    await rerender({
      open: true,
      activeView: 'today',
      options: {
        groupByProject: true,
        logMode: 'immediate',
        selectMode: false,
        calendarVisible: false,
      },
      onToggleGroupByProject,
      onToggleLogMode,
      onToggleSelectMode,
      onToggleCalendar,
    });
    await fireEvent.click(screen.getByTestId('mopt-select-mode'));
    expect(onToggleSelectMode).toHaveBeenCalledTimes(1);
  });

  it('hides Today-specific toggles on non-Today lists such as Inbox and Trash', () => {
    viewport.setForTest(390);
    render(MobileViewOptionsSheet, {
      props: {
        open: true,
        activeView: 'inbox',
        options: {
          groupByProject: false,
          logMode: 'manual',
          selectMode: false,
          calendarVisible: true,
        },
      },
    });

    expect(screen.queryByTestId('mopt-group-project')).not.toBeInTheDocument();
    expect(screen.queryByTestId('mopt-log-mode')).not.toBeInTheDocument();
    expect(screen.queryByTestId('mopt-calendar')).not.toBeInTheDocument();
    expect(screen.getByTestId('mopt-select-mode')).toBeInTheDocument();
    expect(screen.getByTestId('mopt-overdue-style')).toHaveTextContent('Overdue: Checkbox');
    expect(screen.getByTestId('nested-theme-trigger')).toBeInTheDocument();
  });

  it('toggles overdue display style live without closing the options sheet', async () => {
    viewport.setForTest(390);
    overdueStyle.setStyle('checkbox');
    const onToggleOverdueStyle = vi.fn(() => overdueStyle.toggle());

    render(MobileViewOptionsSheet, {
      props: {
        open: true,
        activeView: 'today',
        options: {
          groupByProject: false,
          logMode: 'manual',
          selectMode: false,
          calendarVisible: true,
        },
        onToggleOverdueStyle,
      },
    });

    const btn = screen.getByTestId('mopt-overdue-style');
    expect(btn).toHaveTextContent('Overdue: Checkbox');
    expect(btn).toHaveTextContent('Checkbox & Age');
    expect(btn).toHaveAttribute('aria-label', 'Overdue: Checkbox (Checkbox & Age)');

    await fireEvent.click(btn);
    expect(onToggleOverdueStyle).toHaveBeenCalledTimes(1);
    expect(overdueStyle.style).toBe('subline');
    expect(screen.getByTestId('options-surface')).toBeInTheDocument();
    expect(btn).toHaveTextContent('Overdue: Sub-line');
    expect(btn).toHaveTextContent('Sub-line Context');
    expect(btn).toHaveAttribute('aria-label', 'Overdue: Sub-line (Sub-line Context)');

    await fireEvent.click(btn);
    expect(onToggleOverdueStyle).toHaveBeenCalledTimes(2);
    expect(overdueStyle.style).toBe('section');
    expect(screen.getByTestId('options-surface')).toBeInTheDocument();
    expect(btn).toHaveTextContent('Overdue: Section');
    expect(btn).toHaveTextContent('Carried Over Section');
    expect(btn).toHaveAttribute('aria-label', 'Overdue: Section (Carried Over Section)');

    await fireEvent.click(btn);
    expect(onToggleOverdueStyle).toHaveBeenCalledTimes(3);
    expect(overdueStyle.style).toBe('checkbox');
    expect(btn).toHaveTextContent('Overdue: Checkbox');
    expect(btn).toHaveTextContent('Checkbox & Age');
  });

  it('renders Project utilities when viewing a project and dispatches actions', async () => {
    viewport.setForTest(390);
    const onProjectAction = vi.fn();

    const projectProps = {
      open: true,
      activeView: 'project:p-shell' as const,
      project: {
        id: 'p-shell',
        name: 'Web Foundation',
        progress: 0.5,
        when: 'anytime' as const,
        openCount: 2,
      },
      options: {
        groupByProject: false,
        logMode: 'manual' as const,
        selectMode: false,
        calendarVisible: true,
      },
      onProjectAction,
    };

    const { rerender } = render(MobileViewOptionsSheet, { props: projectProps });

    expect(screen.getByTestId('mopt-proj-heading')).toHaveTextContent('Add Heading');
    expect(screen.getByTestId('mopt-proj-someday')).toHaveTextContent('Park Someday');
    expect(screen.getByTestId('mopt-proj-duplicate')).toHaveTextContent('Duplicate');
    expect(screen.getByTestId('mopt-proj-complete')).toHaveTextContent('Complete Project');
    expect(screen.getByTestId('mopt-proj-trash')).toHaveTextContent('Trash');

    await fireEvent.click(screen.getByTestId('mopt-proj-heading'));
    expect(onProjectAction).toHaveBeenCalledWith('add-heading');

    await rerender({ ...projectProps, open: true });
    await fireEvent.click(screen.getByTestId('mopt-proj-someday'));
    expect(onProjectAction).toHaveBeenCalledWith('park-someday');

    await rerender({ ...projectProps, open: true });
    await fireEvent.click(screen.getByTestId('mopt-proj-duplicate'));
    expect(onProjectAction).toHaveBeenCalledWith('duplicate');

    await rerender({ ...projectProps, open: true });
    await fireEvent.click(screen.getByTestId('mopt-proj-complete'));
    expect(onProjectAction).toHaveBeenCalledWith('complete-project');

    await rerender({ ...projectProps, open: true });
    await fireEvent.click(screen.getByTestId('mopt-proj-trash'));
    expect(onProjectAction).toHaveBeenCalledWith('trash-project');
  });
});
