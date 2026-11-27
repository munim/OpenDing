import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { viewport } from '../../../lib/ui/viewport.svelte';
import MobileViewOptionsSheet from '../MobileViewOptionsSheet.svelte';

describe('MobileViewOptionsSheet', () => {
  afterEach(() => {
    viewport.setForTest(1360);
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
    expect(screen.getByTestId('nested-theme-trigger')).toBeInTheDocument();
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
