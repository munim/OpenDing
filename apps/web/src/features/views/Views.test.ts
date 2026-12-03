import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { getAllContexts, tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import {
  createEmptySnapshot,
  type Area,
  type Project,
  type Snapshot,
  type Task,
  type UserTaskPlan,
} from '../../lib/engine/client';
import { overdueStyle } from '../../lib/ui/overdueStyle.svelte';
import { provideVisibleTaskRows } from '../../lib/workspace/visibleTaskRows.svelte';
import { WorkspaceStore } from '../../lib/workspace/workspaceStore.svelte';
import AreaView from '../projects/AreaView.svelte';
import AnytimeView from './AnytimeView.svelte';
import InboxView from './InboxView.svelte';
import LogbookView from './LogbookView.svelte';
import SpecialViews from './SpecialViews.svelte';
import TodayView from './TodayView.svelte';
import TrashView from './TrashView.svelte';
import UpcomingView from './UpcomingView.svelte';
import {
  buildArchivedHeadingIdSet,
  computeCarriedOverBadge,
  computeProjectProgress,
  computeTaskOverdueState,
  formatCarriedOverDate,
  formatOverdueCompactAge,
  formatOverdueRelativeAge,
  formatShortDate,
  getNextMondayIso,
  groupTasksByHierarchy,
  isTaskEvening,
  isTaskInAnytime,
  isTaskInArchivedHeading,
  isTaskInInbox,
  isTaskInSomeday,
  isTaskInToday,
  isTaskInUpcoming,
  type HeadingEntity,
  type RepeatTemplateEntity,
  type TagEntity,
} from './model';

const TODAY = '2026-11-27';

function makeTask(overrides: Partial<Task> & { id: string; title: string }): Task {
  return {
    notes: '',
    processing: 'processed',
    parent: null,
    deadline: null,
    effort_minutes: null,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    assignee_id: null,
    created_by: 'u1',
    updated_by: 'u1',
    completed_by: null,
    repeat_occurrence: null,
    source_url: null,
    tag_ids: [],
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

function makePlan(
  task_id: string,
  planning: UserTaskPlan['planning'],
  evening_intent = false,
): UserTaskPlan {
  return {
    user_id: 'u1',
    task_id,
    planning,
    evening_intent,
    today_order: null,
    updated_at: 1,
  };
}

const areas: Area[] = [
  {
    id: 'a-work',
    name: 'Work',
    tag_ids: [],
    created_by: 'u1',
    updated_by: 'u1',
    created_at: 1,
    updated_at: 1,
  },
];

const projects: Project[] = [
  {
    id: 'p-web',
    title: 'Web App',
    notes: '',
    area_id: 'a-work',
    planning: 'active',
    deadline: null,
    evening_intent: false,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    tag_ids: [],
    created_by: 'u1',
    updated_by: 'u1',
    created_at: 1,
    updated_at: 1,
  },
];

const tags: TagEntity[] = [
  { id: 'tag-design', name: 'design', parent_id: null, shortcut_slot: 1 },
  { id: 'tag-focus', name: 'focus', parent_id: null, shortcut_slot: 2 },
];

describe('InboxView', () => {
  it('supports inline natural-date scheduling and displays temporary processed banner', async () => {
    const onScheduleTask = vi.fn();
    const onDismissProcessed = vi.fn();
    const inboxTask = makeTask({
      id: 'in-1',
      title: 'Triage design feedback',
      processing: 'inbox',
    });

    render(InboxView, {
      props: {
        tasks: [inboxTask],
        plans: [],
        projects,
        areas,
        tags,
        todayIso: TODAY,
        processedItems: [{ id: 'in-0', title: 'Book dentist' }],
        onScheduleTask,
        onDismissProcessed,
      },
    });

    expect(screen.getByTestId('inbox-processed-banner')).toHaveTextContent('Processed 1 item');
    await fireEvent.click(screen.getByTestId('dismiss-inbox-banner'));
    expect(onDismissProcessed).toHaveBeenCalledTimes(1);

    // Softened hover/focus natural-date pill
    await fireEvent.click(screen.getByTestId('inbox-date-pill-in-1'));
    const input = screen.getByTestId('inbox-date-input-in-1');
    await fireEvent.input(input, { target: { value: 'tonight' } });
    await fireEvent.click(screen.getByTestId('inbox-date-apply-in-1'));

    expect(onScheduleTask).toHaveBeenCalledWith(
      'in-1',
      { scheduled: TODAY },
      true,
      expect.stringContaining('This Evening'),
    );
  });
});

describe('TodayView & ThisEveningSection', () => {
  it('toggles flat/grouped view, tag AND-filter, manual log sweep bar, and This Evening pull/add', async () => {
    const onMoveToEvening = vi.fn();
    const onCreateEveningTask = vi.fn();
    const onLogCompleted = vi.fn();

    const dayTask1 = makeTask({
      id: 'td-1',
      title: 'Refine spacing rhythm',
      parent: { project: { project_id: 'p-web', heading_id: null } },
      effort_minutes: 30,
      tag_ids: ['tag-design', 'tag-focus'],
    });
    const dayTask2 = makeTask({
      id: 'td-2',
      title: 'Reply to Sarah',
      effort_minutes: 15,
      tag_ids: ['tag-design'],
    });
    const eveningTask = makeTask({
      id: 'ev-1',
      title: 'Read design chapter',
      effort_minutes: 45,
    });
    const completedUnlogged = makeTask({
      id: 'done-1',
      title: 'Morning standup',
      lifecycle: { status: 'completed', at: new Date('2026-11-27T09:30:00').getTime() },
    });

    const plans = [
      makePlan('td-1', { scheduled: TODAY }, false),
      makePlan('td-2', { scheduled: TODAY }, false),
      makePlan('ev-1', { scheduled: TODAY }, true),
      makePlan('done-1', { scheduled: TODAY }, false),
    ];

    render(TodayView, {
      props: {
        tasks: [dayTask1, dayTask2, eveningTask, completedUnlogged],
        plans,
        projects,
        areas,
        tags,
        todayIso: TODAY,
        onMoveToEvening,
        onCreateEveningTask,
        onLogCompleted,
      },
    });

    // No heavy Pulse meter or Review Ritual (v62 cutline)
    expect(screen.queryByTestId('today-pulse')).not.toBeInTheDocument();
    expect(screen.queryByText(/review ritual/i)).not.toBeInTheDocument();

    // Subtle inline status strip
    expect(screen.getByTestId('today-status-strip')).toHaveTextContent('1/4 done');
    expect(screen.getByTestId('today-status-strip')).toHaveTextContent('3 left');
    expect(screen.getByTestId('today-status-strip')).toHaveTextContent('~1h 30m planned');
    expect(screen.getByTestId('today-log-mode-toggle')).toHaveTextContent('Log: Immediate');

    // Toggle log mode to manual and back
    await fireEvent.click(screen.getByTestId('today-log-mode-toggle'));
    expect(screen.getByTestId('today-log-mode-toggle')).toHaveTextContent('Log: Manual');
    await fireEvent.click(screen.getByTestId('today-log-mode-toggle'));
    expect(screen.getByTestId('today-log-mode-toggle')).toHaveTextContent('Log: Immediate');

    // Manual-logging sweep bar
    expect(screen.getByTestId('manual-log-sweep-bar')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('log-completed-btn'));
    expect(onLogCompleted).toHaveBeenCalledWith(['done-1']);

    // Flat vs grouped toggle
    expect(screen.getByTestId('today-flat-list')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('today-group-toggle'));
    expect(screen.getByTestId('today-grouped-list')).toBeInTheDocument();
    expect(screen.getByTestId('today-group-project-p-web')).toBeInTheDocument();

    // Collapsible tag filter + emerald-teal AND banner
    await fireEvent.click(screen.getByTestId('tag-filter-toggle'));
    await fireEvent.click(screen.getByTestId('tag-chip-tag-design'));
    await fireEvent.click(screen.getByTestId('tag-chip-tag-focus'));
    expect(screen.getByTestId('active-tag-banner')).toHaveTextContent('#design');
    expect(screen.getByTestId('active-tag-banner')).toHaveTextContent('#focus');
    expect(screen.getByTestId('active-tag-banner')).toHaveTextContent('1 item');
    await fireEvent.click(screen.getByTestId('clear-tag-filters'));

    // This Evening section: effort sum, Pull from Daytime chip tray, inline add
    expect(screen.getByTestId('this-evening-section')).toHaveAttribute('data-drop-evening', '1');
    expect(screen.getByTestId('evening-effort-sum')).toHaveTextContent('~45m');

    await fireEvent.click(screen.getByTestId('toggle-evening-pull'));
    expect(screen.getByTestId('evening-pull-tray')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('pull-evening-td-2'));
    expect(onMoveToEvening).toHaveBeenCalledWith('td-2');

    const eveInput = screen.getByTestId('evening-inline-input');
    await fireEvent.input(eveInput, { target: { value: 'Prep bag for gym' } });
    await fireEvent.submit(screen.getByTestId('evening-inline-form'));
    expect(onCreateEveningTask).toHaveBeenCalledWith('Prep bag for gym');
  });
});

describe('UpcomingView', () => {
  it('folds empty days inline as · Clear, shows deadlines, repeating forecasts, and horizon cards', async () => {
    const onPlanOnDate = vi.fn();

    const tmrTask = makeTask({ id: 'up-1', title: 'Ship beta build' });
    const dueTask = makeTask({
      id: 'due-1',
      title: 'File quarterly taxes',
      deadline: '2026-11-29',
    });
    const horizonTask = makeTask({ id: 'hor-1', title: 'Renew passport' });
    const repeatTemplates: RepeatTemplateEntity[] = [
      {
        id: 'rep-1',
        title: 'Weekly review',
        target_kind: 'task',
        cadence: { daily: { interval: 3 } },
        mode: 'fixed',
        paused: false,
        stopped_at: null,
        parent: null,
      },
    ];

    const plans = [
      makePlan('up-1', { scheduled: '2026-11-28' }),
      makePlan('hor-1', { scheduled: '2026-12-20' }),
    ];

    render(UpcomingView, {
      props: {
        tasks: [tmrTask, dueTask, horizonTask],
        plans,
        projects,
        areas,
        tags,
        repeatTemplates,
        todayIso: TODAY,
        onPlanOnDate,
      },
    });

    // Day 1 (2026-11-28) has task -> not clear
    expect(screen.getByTestId('upcoming-day-1')).toHaveAttribute('data-clear', 'false');
    // Day 2 (2026-11-29) has deadline -> crimson callout
    expect(screen.getByTestId('upcoming-deadline-due-1')).toHaveTextContent('Due · File quarterly taxes');
    // Day 3 (2026-11-30) has repeating forecast
    expect(screen.getByTestId('upcoming-forecast-rep-1')).toHaveTextContent('Weekly review');
    // Day 4 (2026-12-01) is empty -> folded inline with · Clear
    expect(screen.getByTestId('upcoming-day-4')).toHaveAttribute('data-clear', 'true');
    expect(screen.getByTestId('upcoming-clear-4')).toHaveTextContent('· Clear');

    // Horizon card for December 2026
    expect(screen.getByTestId('upcoming-month-card')).toHaveTextContent('Renew passport');

    // + Plan here inline submission
    await fireEvent.click(screen.getByTestId('upcoming-plan-here-4'));
    await fireEvent.input(screen.getByTestId('upcoming-plan-input-4'), {
      target: { value: 'Dentist follow-up' },
    });
    await fireEvent.submit(screen.getByTestId('upcoming-plan-form-4'));
    expect(onPlanOnDate).toHaveBeenCalledWith('2026-12-01', 'Dentist follow-up');
  });
});

describe('archive windows', () => {
  function archiveFixture() {
    const workspace = new WorkspaceStore();
    const { component } = render(() => ({ rows: provideVisibleTaskRows(), context: getAllContexts() }));
    return {
      ...component,
      seed(tasks: Task[], headings: Snapshot['headings'] = []) {
        workspace.hydratePreview({ ...createEmptySnapshot(), tasks, headings, projects, areas }, 'u1');
        const snapshot = workspace.snapshot;
        return {
          tasks: snapshot.allTasks,
          headings: snapshot.allHeadings,
          projects: snapshot.allProjects,
          areas: snapshot.allAreas,
          plans: snapshot.allPlans,
          tags: snapshot.allTags,
          userId: workspace.activeUserId,
        };
      },
    };
  }

  function mountedTaskIds(container: HTMLElement) {
    return within(container).queryAllByTestId('engine-task-row').map((row) => row.dataset.taskId);
  }

  it('windows 2,000 logged tasks across months and keeps the keyboard order live on filters, snapshots, and route changes', async () => {
    const start = Date.UTC(2026, 11, 12, 12);
    const tasks = Array.from({ length: 2000 }, (_, i) => makeTask({
      id: `log-${i}`,
      title: `Logged task ${i}`,
      lifecycle: {
        status: i % 2 === 0 ? 'completed' : 'canceled',
        at: i >= 1925 ? start : Date.UTC(2026, 10, 12, 12),
      },
      logged_at: start + i,
      parent: { project: { project_id: 'p-web', heading_id: 'h-archived' } },
    }));
    const hidden = makeTask({ id: 'trashed', title: 'Trashed log entry', logged_at: start, trashed_at: start });
    const archivedHeadings = [
      { id: 'h-archived', title: 'Archived project heading', project_id: 'p-web', archived_at: start },
    ];
    const { seed, rows, context } = archiveFixture();
    const onToggleComplete = vi.fn();
    const view = render(LogbookView, {
      props: { ...seed([...tasks, hidden], archivedHeadings), onToggleComplete },
      context,
    });
    const newestFirst = [...tasks].reverse();
    const expectRows = (expected: Task[]) => {
      expect(mountedTaskIds(view.container)).toEqual(expected.map((task) => task.id));
      expect(rows.ids).toEqual(mountedTaskIds(view.container));
    };

    expectRows(newestFirst.slice(0, 100));
    expect(screen.getByTestId('logbook-filter-all')).toHaveTextContent('All (2000)');
    expect(screen.getByTestId('logbook-filter-completed')).toHaveTextContent('Completed (1000)');
    expect(screen.getByTestId('logbook-filter-canceled')).toHaveTextContent('Canceled (1000)');
    expect(screen.getByRole('status')).toHaveTextContent('Showing 100 of 2000 items');
    const november = within(screen.getByTestId('logbook-month-2026-11'));
    expect(november.getByText('1925', { exact: true })).toBeVisible();
    expect(november.getAllByTestId('engine-task-row')).toHaveLength(25);
    const first = screen.getAllByTestId('engine-task-row')[0];

    await fireEvent.click(screen.getByRole('button', { name: 'Load more (1900 remaining)' }));
    expectRows(newestFirst.slice(0, 200));
    expect(screen.getAllByTestId('engine-task-row')[0]).toBe(first);
    expect(screen.getByRole('status')).toHaveTextContent('Showing 200 of 2000 items');
    await fireEvent.click(screen.getByRole('button', { name: 'Mark "Logged task 1850" incomplete' }));
    expect(onToggleComplete).toHaveBeenCalledWith('log-1850');

    const nextTasks = newestFirst.slice(1);
    await view.rerender(seed([...nextTasks, hidden], archivedHeadings));
    expectRows(nextTasks.slice(0, 200));
    await fireEvent.click(screen.getByTestId('logbook-filter-completed'));
    const completed = nextTasks.filter((task) => task.lifecycle.status === 'completed');
    expectRows(completed.slice(0, 100));
    expect(screen.getByRole('status')).toHaveTextContent('Showing 100 of 1000 items');
    await fireEvent.click(screen.getByRole('button', { name: 'Load more (900 remaining)' }));
    expectRows(completed.slice(0, 200));
    await view.rerender({ filter: 'canceled' });
    expectRows(nextTasks.filter((task) => task.lifecycle.status === 'canceled').slice(0, 100));
    await view.rerender({ filter: 'completed' });
    expectRows(completed.slice(0, 100));

    const trashProps = seed([hidden]);
    await view.rerender(trashProps);
    expect(screen.getByTestId('logbook-empty')).toHaveTextContent('No completed items');
    expectRows([]);

    await view.rerender(seed(completed.slice(0, 1), archivedHeadings));
    expectRows(completed.slice(0, 1));
    view.unmount();
    expect(rows.ids).toEqual([]);
    const trash = render(TrashView, { props: trashProps, context });
    expect(rows.ids).toEqual(['trashed']);
    expect(mountedTaskIds(trash.container)).toEqual(rows.ids);
  });

  it('shares one Trash window across 2,000 tasks and headings without limiting Restore or Empty Trash', async () => {
    const tasks = Array.from({ length: 2000 }, (_, i) => makeTask({
      id: `trash-${i}`, title: `Trashed task ${i}`, trashed_at: i + 1,
    }));
    const headings = Array.from({ length: 120 }, (_, i) => ({
      id: `heading-${i}`, title: `Trashed heading ${i}`, project_id: 'p-web', trashed_at: i + 1,
    }));
    const { seed, rows, context } = archiveFixture();
    const onRestoreTask = vi.fn();
    const onRestoreHeading = vi.fn();
    const onEmptyTrash = vi.fn();
    const view = render(TrashView, {
      props: {
        ...seed(tasks, headings),
        onRestoreTask, onRestoreHeading, onEmptyTrash,
        isTaskReadOnly: (task) => task.id === 'trash-0',
        isHeadingReadOnly: (heading) => heading.id === 'heading-0',
      },
      context,
    });
    const taskIds = tasks.map((task) => task.id).reverse();
    const headingIds = headings.map((heading) => heading.id).reverse();
    const mountedHeadingIds = () => within(screen.getByTestId('trash-heading-list')).getAllByRole('listitem')
      .map((row) => row.dataset.testid?.replace('trashed-heading-', ''));

    expect(screen.getByRole('status')).toHaveTextContent('Showing 100 of 2120 items');
    expect(screen.getByRole('heading', { name: 'Headings (120)' })).toBeInTheDocument();
    expect(mountedHeadingIds()).toEqual(headingIds.slice(0, 100));
    expect(mountedTaskIds(view.container)).toEqual([]);
    expect(rows.ids).toEqual([]);

    await fireEvent.click(screen.getByRole('button', { name: 'Load more (2020 remaining)' }));
    expect(screen.getByRole('status')).toHaveTextContent('Showing 200 of 2120 items');
    expect(screen.getByRole('heading', { name: 'Tasks (2000)' })).toBeInTheDocument();
    expect(mountedHeadingIds()).toEqual(headingIds);
    expect(mountedTaskIds(view.container)).toEqual(taskIds.slice(0, 80));
    expect(rows.ids).toEqual(mountedTaskIds(view.container));
    await fireEvent.click(screen.getByTestId('restore-task-trash-1999'));
    await fireEvent.click(screen.getByTestId('restore-heading-heading-19'));
    expect(onRestoreTask).toHaveBeenCalledWith('trash-1999');
    expect(onRestoreHeading).toHaveBeenCalledWith('heading-19');

    await fireEvent.click(screen.getByRole('button', { name: 'Empty Trash (2118)' }));
    await fireEvent.click(screen.getByRole('button', { name: 'Delete Permanently' }));
    expect(onEmptyTrash).toHaveBeenCalledWith(taskIds.slice(0, -1), headingIds.slice(0, -1));

    await view.rerender(seed(tasks.slice(-82, -1), headings));
    expect(rows.ids).toEqual(taskIds.slice(1, 81));
    expect(rows.ids).toEqual(mountedTaskIds(view.container));
    await fireEvent.click(screen.getByRole('button', { name: 'Load more (1 remaining)' }));
    expect(rows.ids).toEqual(taskIds.slice(1, 82));
    expect(rows.ids).toEqual(mountedTaskIds(view.container));
    expect(screen.getByRole('status')).toHaveTextContent('Showing 201 of 201 items');
    expect(screen.queryByRole('button', { name: /Load more/ })).not.toBeInTheDocument();

    await view.rerender(seed([]));
    expect(screen.getByTestId('trash-empty')).toBeInTheDocument();
    expect(rows.ids).toEqual([]);
  });
});

describe('AnytimeView, LogbookView, TrashView & SpecialViews', () => {
  it('renders Anytime loose tasks first, grouped projects, and yellow-star Today marker', () => {
    const looseToday = makeTask({ id: 'any-1', title: 'Call Alex' });
    const projTask = makeTask({
      id: 'any-2',
      title: 'Audit layout',
      parent: { project: { project_id: 'p-web', heading_id: null } },
    });

    render(AnytimeView, {
      props: {
        tasks: [looseToday, projTask],
        plans: [makePlan('any-1', { scheduled: TODAY })],
        projects,
        areas,
        tags,
        todayIso: TODAY,
      },
    });

    expect(screen.getByTestId('anytime-loose-list')).toHaveTextContent('Call Alex');
    expect(screen.getByTestId('today-star-marker')).toBeInTheDocument();
    expect(screen.getByTestId('anytime-group-project-p-web')).toHaveTextContent('Audit layout');
  });

  it('filters Logbook by All / Completed / Canceled', async () => {
    const loggedDone = makeTask({
      id: 'log-1',
      title: 'Finished report',
      lifecycle: { status: 'completed', at: Date.now() },
      logged_at: Date.now(),
    });
    const loggedCanceled = makeTask({
      id: 'log-2',
      title: 'Dropped spike',
      lifecycle: { status: 'canceled', at: Date.now() },
      logged_at: Date.now(),
    });

    render(LogbookView, {
      props: {
        tasks: [loggedDone, loggedCanceled],
        plans: [],
        projects,
        areas,
        tags,
      },
    });

    expect(screen.getByText('Finished report')).toBeInTheDocument();
    expect(screen.getByText('Dropped spike')).toBeInTheDocument();

    await fireEvent.click(screen.getByTestId('logbook-filter-completed'));
    expect(screen.getByText('Finished report')).toBeInTheDocument();
    expect(screen.queryByText('Dropped spike')).not.toBeInTheDocument();

    await fireEvent.click(screen.getByTestId('logbook-filter-canceled'));
    expect(screen.queryByText('Finished report')).not.toBeInTheDocument();
    expect(screen.getByText('Dropped spike')).toBeInTheDocument();
  });

  it('supports Restore and inline Empty Trash confirmation without modal dialogs', async () => {
    const onRestoreTask = vi.fn();
    const onEmptyTrash = vi.fn();
    const trashed = makeTask({
      id: 'tr-1',
      title: 'Old draft',
      trashed_at: Date.now(),
    });

    render(TrashView, {
      props: {
        tasks: [trashed],
        plans: [],
        projects,
        areas,
        tags,
        onRestoreTask,
        onEmptyTrash,
      },
    });

    await fireEvent.click(screen.getByTestId('restore-task-tr-1'));
    expect(onRestoreTask).toHaveBeenCalledWith('tr-1');

    await fireEvent.click(screen.getByTestId('empty-trash-trigger'));
    expect(screen.getByTestId('empty-trash-confirm')).toBeInTheDocument();
    expect(document.querySelector('dialog')).toBeNull();

    await fireEvent.click(screen.getByTestId('confirm-empty-trash'));
    expect(onEmptyTrash).toHaveBeenCalledWith(['tr-1']);
  });

  it('renders trashed headings with parent project breadcrumb, supports Restore, and includes headings in Empty Trash even when no tasks are trashed', async () => {
    const onRestoreHeading = vi.fn();
    const onOpenProject = vi.fn();
    const onEmptyTrash = vi.fn();
    const trashedHeadings: HeadingEntity[] = [
      {
        id: 'h-tr-1',
        project_id: 'p-web',
        title: 'Retired Phase',
        archived_at: 1000,
        trashed_at: 2000,
      },
      {
        id: 'h-tr-orphan',
        project_id: 'p-missing',
        title: 'Orphan Heading',
        archived_at: 1000,
        trashed_at: 2100,
      },
      {
        id: 'h-active',
        project_id: 'p-web',
        title: 'Active Phase',
        archived_at: null,
        trashed_at: null,
      },
    ];

    render(TrashView, {
      props: {
        tasks: [],
        plans: [],
        projects,
        areas,
        tags,
        headings: trashedHeadings,
        onRestoreHeading,
        onOpenProject,
        onEmptyTrash,
      },
    });

    // Not empty when only trashed headings exist; orphan & non-trashed headings excluded
    expect(screen.queryByTestId('trash-empty')).not.toBeInTheDocument();
    expect(screen.getByTestId('trashed-heading-h-tr-1')).toBeInTheDocument();
    expect(screen.getByTestId('trashed-heading-title-h-tr-1')).toHaveTextContent('Retired Phase');
    expect(screen.getByTestId('trashed-heading-project-h-tr-1')).toHaveTextContent('Web App');
    expect(screen.queryByTestId('trashed-heading-h-tr-orphan')).not.toBeInTheDocument();
    expect(screen.queryByTestId('trashed-heading-h-active')).not.toBeInTheDocument();

    // Parent project breadcrumb opens parent project
    await fireEvent.click(screen.getByTestId('trashed-heading-project-h-tr-1'));
    expect(onOpenProject).toHaveBeenCalledWith('p-web');

    // Restore heading callback
    await fireEvent.click(screen.getByTestId('restore-heading-h-tr-1'));
    expect(onRestoreHeading).toHaveBeenCalledWith('h-tr-1');

    // Empty Trash counter & inline confirm includes trashed headings
    expect(screen.getByTestId('empty-trash-trigger')).toHaveTextContent('Empty Trash (1)');
    await fireEvent.click(screen.getByTestId('empty-trash-trigger'));
    expect(screen.getByTestId('empty-trash-confirm')).toHaveTextContent(
      'Permanently delete 1 item?',
    );
    await fireEvent.click(screen.getByTestId('confirm-empty-trash'));
    expect(onEmptyTrash).toHaveBeenCalledWith([], ['h-tr-1']);
  });

  it('disables read-only heading Restore and excludes read-only headings and tasks from Empty Trash', async () => {
    const onRestoreTask = vi.fn();
    const onRestoreHeading = vi.fn();
    const onEmptyTrash = vi.fn();
    const editableTask = makeTask({
      id: 'tr-edit',
      title: 'Editable draft',
      trashed_at: 2000,
    });
    const readOnlyTask = makeTask({
      id: 'tr-ro',
      title: 'Viewer shared task',
      trashed_at: 2100,
    });
    const mixedHeadings: HeadingEntity[] = [
      {
        id: 'h-tr-edit',
        project_id: 'p-web',
        title: 'Editable Phase',
        archived_at: 1000,
        trashed_at: 2200,
      },
      {
        id: 'h-tr-ro',
        project_id: 'p-web',
        title: 'Shared Read-Only Phase',
        archived_at: 1000,
        trashed_at: 2300,
      },
    ];

    const mixed = render(TrashView, {
      props: {
        tasks: [editableTask, readOnlyTask],
        plans: [],
        projects,
        areas,
        tags,
        headings: mixedHeadings,
        isTaskReadOnly: (t) => t.id === 'tr-ro',
        isHeadingReadOnly: (h) => h.id === 'h-tr-ro',
        onRestoreTask,
        onRestoreHeading,
        onEmptyTrash,
      },
    });

    const roHeadingBtn = screen.getByTestId('restore-heading-h-tr-ro');
    expect(roHeadingBtn).toBeDisabled();
    expect(roHeadingBtn).toHaveAttribute('title', expect.stringContaining('read-only'));
    expect(roHeadingBtn).toHaveAttribute('aria-label', expect.stringContaining('read-only'));
    await fireEvent.click(roHeadingBtn);
    expect(onRestoreHeading).not.toHaveBeenCalled();

    const editHeadingBtn = screen.getByTestId('restore-heading-h-tr-edit');
    expect(editHeadingBtn).not.toBeDisabled();
    await fireEvent.click(editHeadingBtn);
    expect(onRestoreHeading).toHaveBeenCalledWith('h-tr-edit');

    expect(screen.getByTestId('restore-task-tr-ro')).toBeDisabled();

    // Empty Trash counts and purges only editable items
    expect(screen.getByTestId('empty-trash-trigger')).toHaveTextContent('Empty Trash (2)');
    await fireEvent.click(screen.getByTestId('empty-trash-trigger'));
    expect(screen.getByTestId('empty-trash-confirm')).toHaveTextContent(
      'Permanently delete 2 items?',
    );
    await fireEvent.click(screen.getByTestId('confirm-empty-trash'));
    expect(onEmptyTrash).toHaveBeenCalledWith(['tr-edit'], ['h-tr-edit']);

    mixed.unmount();

    // When all trashed items are read-only, Empty Trash is disabled and blocked
    const onEmptyReadOnly = vi.fn();
    render(TrashView, {
      props: {
        tasks: [readOnlyTask],
        plans: [],
        projects,
        areas,
        tags,
        headings: [mixedHeadings[1]],
        isTaskReadOnly: () => true,
        isHeadingReadOnly: () => true,
        onRestoreTask,
        onRestoreHeading,
        onEmptyTrash: onEmptyReadOnly,
      },
    });

    const emptyTrigger = screen.getByTestId('empty-trash-trigger');
    expect(emptyTrigger).toBeDisabled();
    expect(emptyTrigger).toHaveAttribute('title', expect.stringContaining('Read-only'));
    await fireEvent.click(emptyTrigger);
    expect(screen.queryByTestId('empty-trash-confirm')).not.toBeInTheDocument();
    expect(onEmptyReadOnly).not.toHaveBeenCalled();
  });

  it('renders SpecialViews global-tag and all-projects cleanly', () => {
    const tagged = makeTask({
      id: 'gt-1',
      title: 'Audit contrast',
      tag_ids: ['tag-design'],
    });

    render(SpecialViews, {
      props: {
        route: { kind: 'global-tag', tag: 'design' },
        tasks: [tagged],
        plans: [],
        projects,
        areas,
        tags,
        todayIso: TODAY,
      },
    });

    expect(screen.getByTestId('special-view-global-tag')).toHaveTextContent('#design');
    expect(screen.getByTestId('global-tag-list')).toHaveTextContent('Audit contrast');
  });

  it('highlights carried-over tasks inline in TodayView and AnytimeView while preserving order and suppressing closed tasks', async () => {
    const firstToday = makeTask({ id: 'ord-1', title: 'First manual task' });
    const carriedOver = makeTask({
      id: 'ord-2',
      title: 'Carried over task',
      deadline: '2026-12-05', // Future deadline must NOT be colored as overdue deadline
    });
    const completedCarried = makeTask({
      id: 'ord-3',
      title: 'Completed carried task',
      lifecycle: { status: 'completed', at: new Date('2026-11-27T08:00:00').getTime() },
    });

    const plans = [
      makePlan('ord-1', { scheduled: TODAY }, false),
      makePlan('ord-2', { scheduled: '2026-11-24' }, false),
      makePlan('ord-3', { scheduled: '2026-11-24' }, false),
    ];

    overdueStyle.setStyle('checkbox');
    try {
      const todayView = render(TodayView, {
        props: {
          tasks: [firstToday, carriedOver, completedCarried],
          plans,
          projects,
          areas,
          tags,
          todayIso: TODAY,
        },
      });

      // Preserves manual Today order inline (no separate Overdue section, no heavy row red tint)
      const rows = screen.getAllByTestId('engine-task-row');
      expect(rows.map((r) => r.getAttribute('data-task-id'))).toEqual(['ord-1', 'ord-2', 'ord-3']);
      expect(rows[0]).not.toHaveClass('is-overdue');
      expect(rows[1]).not.toHaveClass('is-overdue');
      expect(rows[1]).toHaveAttribute('data-overdue', 'true');
      expect(rows[1]).toHaveAttribute('data-carried-over', 'true');
      expect(rows[1]!.querySelector('button.chk')).toHaveClass('is-overdue-amber');
      expect(screen.getByTestId('views-row-overdue-age-ord-2')).toHaveTextContent('3d');
      // Future deadline stays calm even when start date is carried over
      expect(screen.getByTestId('views-row-deadline-ord-2')).not.toHaveClass('overdue-meta');
      // Completed task is never highlighted as overdue
      expect(rows[2]).not.toHaveClass('is-overdue');
      expect(rows[2]!.querySelector('button.chk')).not.toHaveClass('is-overdue-amber');
      expect(screen.queryByTestId('views-row-overdue-age-ord-3')).not.toBeInTheDocument();

      // Switch live to subline mode -> neutral checkbox, no trailing age, sub-line marker rendered
      overdueStyle.setStyle('subline');
      await tick();
      expect(rows[1]!.querySelector('button.chk')).not.toHaveClass('is-overdue-amber');
      expect(screen.queryByTestId('views-row-overdue-age-ord-2')).not.toBeInTheDocument();
      const subline = screen.getByTestId('views-row-overdue-subline-ord-2');
      expect(subline).toHaveTextContent('3d ago');
      expect(subline.querySelector('.views-overdue-dot')).not.toBeNull();
      expect(screen.queryByTestId('views-row-overdue-subline-ord-3')).not.toBeInTheDocument();
      todayView.unmount();

      // AnytimeView renders the same compact age in checkbox mode and quiet muted date in section mode
      overdueStyle.setStyle('checkbox');
      const anytimeView = render(AnytimeView, {
        props: {
          tasks: [firstToday, carriedOver],
          plans,
          projects,
          areas,
          tags,
          todayIso: TODAY,
        },
      });
      expect(screen.getByTestId('views-row-overdue-age-ord-2')).toHaveTextContent('3d');
      expect(screen.queryByTestId('views-row-overdue-age-ord-1')).not.toBeInTheDocument();
      overdueStyle.setStyle('section');
      await tick();
      expect(screen.queryByTestId('views-row-overdue-age-ord-2')).not.toBeInTheDocument();
      const anytimeDate = screen.getByTestId('views-row-overdue-date-ord-2');
      expect(anytimeDate).toHaveAttribute('title', 'Scheduled for 2026-11-24');
      expect(anytimeDate.textContent?.trim()).toMatch(/24/);
      expect(screen.queryByTestId('views-row-overdue-date-ord-1')).not.toBeInTheDocument();
      anytimeView.unmount();
    } finally {
      overdueStyle.setStyle('checkbox');
    }
  });

  it('renders collapsible Carried over section, Group by Project, This Evening preservation, and Reschedule bulk triage in section mode', async () => {
    window.sessionStorage.removeItem('opending-today-carried-over-collapsed');
    overdueStyle.setStyle('section');
    try {
      const carriedA = makeTask({
        id: 'co-1',
        title: 'Yesterday carryover',
        parent: { project: { project_id: 'p-web', heading_id: null } },
        tag_ids: ['tag-design'],
      });
      const carriedB = makeTask({
        id: 'co-2',
        title: 'Older carryover with missed deadline',
        deadline: '2026-11-25',
      });
      const todayTask = makeTask({
        id: 'td-1',
        title: 'Today task',
        parent: { project: { project_id: 'p-web', heading_id: null } },
        tag_ids: ['tag-focus'],
      });
      const eveningCarried = makeTask({
        id: 'ev-co',
        title: 'Evening carryover',
      });
      const completedCarried = makeTask({
        id: 'done-co',
        title: 'Completed carryover',
        lifecycle: { status: 'completed', at: new Date('2026-11-27T08:00:00').getTime() },
      });

      const plans = [
        makePlan('co-1', { scheduled: '2026-11-26' }, false),
        makePlan('co-2', { scheduled: '2026-11-24' }, false),
        makePlan('td-1', { scheduled: TODAY }, false),
        makePlan('ev-co', { scheduled: '2026-11-25' }, true),
        makePlan('done-co', { scheduled: '2026-11-24' }, false),
      ];
      const onRescheduleCarriedOver = vi.fn();

      const view = render(TodayView, {
        props: {
          tasks: [carriedA, carriedB, todayTask, eveningCarried, completedCarried],
          plans,
          projects,
          areas,
          tags,
          todayIso: TODAY,
          overdueStyle: 'section',
          onRescheduleCarriedOver,
        },
      });

      // Carried over section at top with count 2 (excludes Evening and completed tasks)
      const carriedSection = screen.getByTestId('carried-over-section');
      expect(carriedSection).toBeVisible();
      expect(screen.getByTestId('carried-over-toggle')).toHaveTextContent('Carried over (2)');
      expect(screen.getByTestId('carried-over-toggle')).toHaveAttribute('aria-expanded', 'true');
      const carriedRows = within(screen.getByTestId('carried-over-list')).getAllByTestId('engine-task-row');
      expect(carriedRows.map((r) => r.getAttribute('data-task-id'))).toEqual(['co-1', 'co-2']);
      // co-1 neutral checkbox + Yesterday muted date; co-2 missed deadline keeps red checkbox + short date
      expect(carriedRows[0]!.querySelector('button.chk')).not.toHaveClass('is-overdue-amber');
      expect(carriedRows[0]!.querySelector('button.chk')).not.toHaveClass('is-overdue-deadline');
      expect(screen.getByTestId('views-row-overdue-date-co-1')).toHaveTextContent('Yesterday');
      expect(carriedRows[1]!.querySelector('button.chk')).toHaveClass('is-overdue-deadline');
      expect(screen.getByTestId('views-row-overdue-date-co-2')).toHaveAttribute('title', 'Scheduled for 2026-11-24');

      // Today sub-header renders below Carried over with remaining daytime tasks
      expect(screen.getByTestId('today-subhead')).toHaveTextContent('Today');
      const todayRows = within(screen.getByTestId('today-flat-list')).getAllByTestId('engine-task-row');
      expect(todayRows.map((r) => r.getAttribute('data-task-id'))).toEqual(['td-1', 'done-co']);

      // Evening carried-over task stays in This Evening with muted right-aligned date
      const eveningSection = screen.getByTestId('this-evening-section');
      expect(within(eveningSection).getByText('Evening carryover')).toBeVisible();
      expect(within(eveningSection).getByTestId('views-row-overdue-date-ev-co')).toHaveAttribute(
        'title',
        'Scheduled for 2026-11-25',
      );

      // Collapse state toggles and persists in sessionStorage
      await fireEvent.click(screen.getByTestId('carried-over-toggle'));
      expect(screen.getByTestId('carried-over-toggle')).toHaveAttribute('aria-expanded', 'false');
      expect(screen.queryByTestId('carried-over-list')).not.toBeInTheDocument();
      expect(window.sessionStorage.getItem('opending-today-carried-over-collapsed')).toBe('true');
      await fireEvent.click(screen.getByTestId('carried-over-toggle'));
      expect(screen.getByTestId('carried-over-list')).toBeVisible();
      expect(window.sessionStorage.getItem('opending-today-carried-over-collapsed')).toBe('false');

      // Group by Project keeps Carried over flat at top with project breadcrumbs above Today groups
      await fireEvent.click(screen.getByTestId('today-group-toggle'));
      expect(screen.getByTestId('carried-over-list')).toBeVisible();
      expect(within(screen.getByTestId('carried-over-list')).getByText('Web App')).toBeVisible();
      expect(screen.getByTestId('today-subhead')).toBeVisible();
      expect(screen.getByTestId('today-grouped-list')).toBeVisible();
      await fireEvent.click(screen.getByTestId('today-group-toggle'));

      // Reschedule menu: Tomorrow, Next Week (2026-11-27 Fri -> 2026-11-30 Mon), Anytime, Someday, Pick Date
      await fireEvent.click(screen.getByTestId('carried-over-reschedule-btn'));
      expect(screen.getByTestId('reschedule-carried-over-menu')).toBeVisible();
      await fireEvent.click(screen.getByTestId('reschedule-opt-tomorrow'));
      expect(onRescheduleCarriedOver).toHaveBeenLastCalledWith(
        ['co-1', 'co-2'],
        { scheduled: '2026-11-28' },
        'Tomorrow',
      );

      await fireEvent.click(screen.getByTestId('carried-over-reschedule-btn'));
      await fireEvent.click(screen.getByTestId('reschedule-opt-next-week'));
      expect(onRescheduleCarriedOver).toHaveBeenLastCalledWith(
        ['co-1', 'co-2'],
        { scheduled: '2026-11-30' },
        'Next Week',
      );

      await fireEvent.click(screen.getByTestId('carried-over-reschedule-btn'));
      await fireEvent.click(screen.getByTestId('reschedule-opt-anytime'));
      expect(onRescheduleCarriedOver).toHaveBeenLastCalledWith(['co-1', 'co-2'], 'active', 'Anytime');

      await fireEvent.click(screen.getByTestId('carried-over-reschedule-btn'));
      await fireEvent.click(screen.getByTestId('reschedule-opt-someday'));
      expect(onRescheduleCarriedOver).toHaveBeenLastCalledWith(['co-1', 'co-2'], 'someday', 'Someday');

      await fireEvent.click(screen.getByTestId('carried-over-reschedule-btn'));
      await fireEvent.click(screen.getByTestId('reschedule-opt-pick-date'));
      const dateInput = screen.getByTestId('reschedule-date-input') as HTMLInputElement;
      await fireEvent.input(dateInput, { target: { value: '2026-12-10' } });
      await fireEvent.click(screen.getByTestId('reschedule-date-apply'));
      expect(onRescheduleCarriedOver).toHaveBeenLastCalledWith(
        ['co-1', 'co-2'],
        { scheduled: '2026-12-10' },
        expect.stringMatching(/10/),
      );

      // Tag filter hiding all carried-over tasks hides BOTH Carried over and Today sub-header
      await fireEvent.click(screen.getByTestId('tag-filter-toggle'));
      await fireEvent.click(screen.getByTestId('tag-chip-tag-focus'));
      expect(screen.queryByTestId('carried-over-section')).not.toBeInTheDocument();
      expect(screen.queryByTestId('today-subhead')).not.toBeInTheDocument();
      await fireEvent.click(screen.getByTestId('tag-chip-tag-focus'));

      // Tag filter narrowing carried-over tasks passes only visible IDs to Reschedule
      await fireEvent.click(screen.getByTestId('tag-chip-tag-design'));
      expect(screen.getByTestId('carried-over-toggle')).toHaveTextContent('Carried over (1)');
      expect(screen.getByTestId('today-subhead')).toBeVisible();
      expect(screen.getByTestId('today-drop-empty')).toBeVisible();
      await fireEvent.click(screen.getByTestId('carried-over-reschedule-btn'));
      await fireEvent.click(screen.getByTestId('reschedule-opt-today'));
      expect(onRescheduleCarriedOver).toHaveBeenLastCalledWith(
        ['co-1'],
        { scheduled: TODAY },
        'Today',
      );

      view.unmount();
    } finally {
      window.sessionStorage.removeItem('opending-today-carried-over-collapsed');
      overdueStyle.setStyle('checkbox');
    }
  });

  it('formats compact and relative overdue age labels while preserving legacy CarriedOverBadge fields', () => {
    expect(formatOverdueCompactAge(1)).toBe('1d');
    expect(formatOverdueCompactAge(2)).toBe('2d');
    expect(formatOverdueCompactAge(5)).toBe('5d');
    expect(formatOverdueCompactAge(0)).toBe('');
    expect(formatOverdueCompactAge(-3)).toBe('');
    expect(formatOverdueCompactAge(Number.NaN)).toBe('');

    expect(formatOverdueRelativeAge(1)).toBe('Yesterday');
    expect(formatOverdueRelativeAge(2)).toBe('2d ago');
    expect(formatOverdueRelativeAge(5)).toBe('5d ago');
    expect(formatOverdueRelativeAge(0)).toBe('');
    expect(formatOverdueRelativeAge(-1)).toBe('');

    const task = makeTask({ id: 'age-1', title: 'Overdue check' });
    const yesterdayBadge = computeCarriedOverBadge(
      task,
      makePlan('age-1', { scheduled: '2026-11-26' }),
      TODAY,
    );
    expect(yesterdayBadge).toMatchObject({
      startDaysOverdue: 1,
      label: 'Yesterday',
      compactAgeLabel: '1d',
      relativeAgeLabel: 'Yesterday',
    });

    const fiveDayState = computeTaskOverdueState(
      task,
      makePlan('age-1', { scheduled: '2026-11-22' }),
      TODAY,
    );
    expect(fiveDayState.isOverdue).toBe(true);
    expect(fiveDayState.carriedOver).toMatchObject({
      startDaysOverdue: 5,
      label: '5d overdue',
      compactAgeLabel: '5d',
      relativeAgeLabel: '5d ago',
      dateLabel: formatShortDate('2026-11-22'),
    });
  });

  it('formats carried-over dates and computes next Monday across weekdays and rollovers', () => {
    // 1 day before today -> Yesterday; 2+ days -> short date matching formatShortDate
    expect(formatCarriedOverDate('2026-12-01', '2026-12-02')).toBe('Yesterday');
    expect(formatCarriedOverDate('2026-11-30', '2026-12-02')).toBe(formatShortDate('2026-11-30'));
    expect(formatCarriedOverDate('2025-12-31', '2026-01-01')).toBe('Yesterday');
    expect(formatCarriedOverDate('2025-12-29', '2026-01-02')).toBe(formatShortDate('2025-12-29'));
    // Leap-year boundary
    expect(formatCarriedOverDate('2024-02-29', '2024-03-01')).toBe('Yesterday');
    expect(formatCarriedOverDate('2024-02-28', '2024-03-01')).toBe(formatShortDate('2024-02-28'));
    // Today, future, or invalid -> empty
    expect(formatCarriedOverDate('2026-12-02', '2026-12-02')).toBe('');
    expect(formatCarriedOverDate('2026-12-05', '2026-12-02')).toBe('');
    expect(formatCarriedOverDate('2026-02-30', '2026-12-02')).toBe('');

    // Completed, canceled, logged, and trashed tasks never produce carried-over date labels
    const pastPlan = makePlan('sup-1', { scheduled: '2026-11-20' });
    for (const suppressed of [
      makeTask({ id: 'sup-1', title: 'Done', lifecycle: { status: 'completed', at: 1 } }),
      makeTask({ id: 'sup-1', title: 'Canceled', lifecycle: { status: 'canceled', at: 1 } }),
      makeTask({ id: 'sup-1', title: 'Logged', logged_at: 1 }),
      makeTask({ id: 'sup-1', title: 'Trashed', trashed_at: 1 }),
    ]) {
      expect(computeTaskOverdueState(suppressed, pastPlan, TODAY).carriedOver).toBeNull();
    }

    // All 7 weekdays (2026-11-29 is Sun .. 2026-12-05 is Sat)
    expect(getNextMondayIso('2026-11-29')).toBe('2026-11-30'); // Sun -> +1d
    expect(getNextMondayIso('2026-11-30')).toBe('2026-12-07'); // Mon -> +7d (month rollover)
    expect(getNextMondayIso('2026-12-01')).toBe('2026-12-07'); // Tue -> +6d
    expect(getNextMondayIso('2026-12-02')).toBe('2026-12-07'); // Wed -> +5d
    expect(getNextMondayIso('2026-12-03')).toBe('2026-12-07'); // Thu -> +4d
    expect(getNextMondayIso('2026-12-04')).toBe('2026-12-07'); // Fri -> +3d
    expect(getNextMondayIso('2026-12-05')).toBe('2026-12-07'); // Sat -> +2d

    // Year rollover & leap-year rollover
    expect(getNextMondayIso('2026-12-28')).toBe('2027-01-04'); // Mon -> +7d across year
    expect(getNextMondayIso('2026-12-31')).toBe('2027-01-04'); // Thu -> +4d across year
    expect(getNextMondayIso('2024-02-26')).toBe('2024-03-04'); // Leap-year Mon -> +7d
    expect(getNextMondayIso('2024-02-29')).toBe('2024-03-04'); // Leap day Thu -> +4d
  });
});

describe('Rapid consecutive inline task creation across views', () => {
  it('retains focus across consecutive Enter entries in ThisEveningSection and exits cleanly on Escape / empty Enter', async () => {
    let resolveCreate!: () => void;
    const onCreateEveningTask = vi.fn(
      () =>
        new Promise<void>((res) => {
          resolveCreate = res;
        }),
    );

    render(TodayView, {
      props: {
        tasks: [],
        plans: [],
        projects,
        areas,
        tags,
        todayIso: TODAY,
        onCreateEveningTask,
      },
    });

    const eveInput = screen.getByTestId('evening-inline-input') as HTMLInputElement;
    eveInput.focus();
    expect(document.activeElement).toBe(eveInput);

    await fireEvent.input(eveInput, { target: { value: 'Stretch 10m' } });
    await fireEvent.keyDown(eveInput, { key: 'Enter' });
    expect(eveInput).not.toBeDisabled();
    expect(document.activeElement).toBe(eveInput);
    resolveCreate();
    await waitFor(() => expect(eveInput).not.toHaveAttribute('aria-busy'));
    await tick();

    expect(document.activeElement).toBe(eveInput);
    expect(eveInput.value).toBe('');

    await fireEvent.input(eveInput, { target: { value: 'Read 20 pages' } });
    await fireEvent.keyDown(eveInput, { key: 'Enter' });
    resolveCreate();
    await waitFor(() => expect(eveInput).not.toHaveAttribute('aria-busy'));
    await tick();

    expect(onCreateEveningTask).toHaveBeenNthCalledWith(1, 'Stretch 10m');
    expect(onCreateEveningTask).toHaveBeenNthCalledWith(2, 'Read 20 pages');
    expect(document.activeElement).toBe(eveInput);

    // Empty Enter exits focus cleanly
    await fireEvent.keyDown(eveInput, { key: 'Enter' });
    expect(document.activeElement).not.toBe(eveInput);

    // Escape exits focus cleanly and clears draft
    eveInput.focus();
    await fireEvent.input(eveInput, { target: { value: 'Discard' } });
    await fireEvent.keyDown(eveInput, { key: 'Escape' });
    expect(eveInput.value).toBe('');
    expect(document.activeElement).not.toBe(eveInput);
  });

  it('keeps UpcomingView day composer open and focused across consecutive Enter entries and closes on Escape / empty Enter', async () => {
    const onPlanOnDate = vi.fn(async () => {});

    render(UpcomingView, {
      props: {
        tasks: [],
        plans: [],
        projects,
        areas,
        tags,
        todayIso: TODAY,
        onPlanOnDate,
      },
    });

    await fireEvent.click(screen.getByTestId('upcoming-plan-here-2'));
    const input = screen.getByTestId('upcoming-plan-input-2') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(input));

    await fireEvent.input(input, { target: { value: 'Order coffee beans' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(onPlanOnDate).toHaveBeenCalledWith('2026-11-29', 'Order coffee beans'));
    await tick();
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe('');

    await fireEvent.input(input, { target: { value: 'Water plants' } });
    await fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => expect(onPlanOnDate).toHaveBeenCalledWith('2026-11-29', 'Water plants'));
    await tick();
    expect(document.activeElement).toBe(input);

    // Empty Enter closes the day composer
    await fireEvent.keyDown(input, { key: 'Enter' });
    expect(screen.queryByTestId('upcoming-plan-form-2')).not.toBeInTheDocument();

    // Re-open and close via Escape
    await fireEvent.click(screen.getByTestId('upcoming-plan-here-2'));
    const reopened = screen.getByTestId('upcoming-plan-input-2') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(reopened));
    await fireEvent.keyDown(reopened, { key: 'Escape' });
    expect(screen.queryByTestId('upcoming-plan-form-2')).not.toBeInTheDocument();
  });

  it('omits inline + New To-Do triggers across InboxView, TodayView, AnytimeView, and AreaView', () => {
    const inbox = render(InboxView, {
      props: {
        tasks: [],
        plans: [],
        projects,
        areas,
        tags,
        todayIso: TODAY,
      },
    });
    expect(screen.queryByTestId('inbox-inline-create-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('inbox-inline-composer')).not.toBeInTheDocument();
    inbox.unmount();

    const today = render(TodayView, {
      props: {
        tasks: [],
        plans: [],
        projects,
        areas,
        tags,
        todayIso: TODAY,
      },
    });
    expect(screen.queryByTestId('today-inline-create-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('today-inline-composer')).not.toBeInTheDocument();
    today.unmount();

    const anytime = render(AnytimeView, {
      props: {
        tasks: [],
        plans: [],
        projects,
        areas,
        tags,
        todayIso: TODAY,
      },
    });
    expect(screen.queryByTestId('anytime-inline-create-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('anytime-inline-composer')).not.toBeInTheDocument();
    anytime.unmount();

    const areaView = render(AreaView, {
      props: {
        area: areas[0],
        tasks: [],
        plans: [],
        projects,
        areas,
        tags,
        todayIso: TODAY,
      },
    });
    expect(screen.queryByTestId('area-inline-create-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('area-inline-composer')).not.toBeInTheDocument();
    areaView.unmount();
  });
});

describe('Archived heading visibility selectors & SpecialViews containment', () => {
  it('excludes tasks in archived headings across model selectors, progress, hierarchy, and SpecialViews', () => {
    const headings: HeadingEntity[] = [
      { id: 'h-active', project_id: 'p-web', title: 'Active', archived_at: null },
      { id: 'h-archived', project_id: 'p-web', title: 'Archived', archived_at: 1_700_000_000_000 },
    ];
    const archivedIds = buildArchivedHeadingIdSet(headings);
    expect([...archivedIds]).toEqual(['h-archived']);

    const activeTask = makeTask({
      id: 't-active',
      title: 'Visible active task',
      deadline: '2026-11-29',
      tag_ids: ['tag-design'],
      parent: { project: { project_id: 'p-web', heading_id: 'h-active' } },
    });
    const archivedToday = makeTask({
      id: 't-arch-today',
      title: 'Hidden today task',
      deadline: '2026-11-28',
      tag_ids: ['tag-design'],
      parent: { project: { project_id: 'p-web', heading_id: 'h-archived' } },
    });
    const archivedInbox = makeTask({
      id: 't-arch-inbox',
      title: 'Hidden inbox task',
      processing: 'inbox',
      parent: { project: { project_id: 'p-web', heading_id: 'h-archived' } },
    });
    const archivedUpcoming = makeTask({
      id: 't-arch-upcoming',
      title: 'Hidden upcoming task',
      parent: { project: { project_id: 'p-web', heading_id: 'h-archived' } },
    });
    const archivedSomeday = makeTask({
      id: 't-arch-someday',
      title: 'Hidden someday task',
      parent: { project: { project_id: 'p-web', heading_id: 'h-archived' } },
    });

    const todayPlan = makePlan('t-arch-today', { scheduled: TODAY }, true);
    const activePlan = makePlan('t-active', { scheduled: TODAY }, true);
    const upcomingPlan = makePlan('t-arch-upcoming', { scheduled: '2026-11-28' }, false);
    const somedayPlan = makePlan('t-arch-someday', 'someday', false);

    expect(isTaskInArchivedHeading(activeTask, archivedIds)).toBe(false);
    expect(isTaskInArchivedHeading(archivedToday, archivedIds)).toBe(true);

    expect(isTaskInInbox(archivedInbox, archivedIds)).toBe(false);
    expect(isTaskInToday(activeTask, activePlan, TODAY, archivedIds)).toBe(true);
    expect(isTaskInToday(archivedToday, todayPlan, TODAY, archivedIds)).toBe(false);
    expect(isTaskEvening(archivedToday, todayPlan, TODAY, archivedIds)).toBe(false);
    expect(isTaskInAnytime(activeTask, activePlan, TODAY, archivedIds)).toBe(true);
    expect(isTaskInAnytime(archivedToday, todayPlan, TODAY, archivedIds)).toBe(false);
    expect(isTaskInUpcoming(archivedUpcoming, upcomingPlan, TODAY, archivedIds)).toBe(false);
    expect(isTaskInSomeday(archivedSomeday, somedayPlan, archivedIds)).toBe(false);

    const allTasks = [activeTask, archivedToday, archivedInbox, archivedUpcoming, archivedSomeday];
    const progress = computeProjectProgress('p-web', allTasks, archivedIds);
    expect(progress).toEqual({ completed: 0, open: 1, total: 1, ratio: 0 });

    const grouped = groupTasksByHierarchy(allTasks, areas, projects, allTasks, archivedIds);
    expect(grouped.groups).toHaveLength(1);
    expect(grouped.groups[0]!.tasks.map((t) => t.id)).toEqual(['t-active']);

    // SpecialViews (deadlines & project fallback) exclude archived-heading tasks
    const deadlinesView = render(SpecialViews, {
      props: {
        route: { kind: 'deadlines' },
        tasks: allTasks,
        plans: [activePlan, todayPlan, upcomingPlan, somedayPlan],
        projects,
        areas,
        tags,
        headings,
        todayIso: TODAY,
      },
    });
    expect(screen.getByText('Visible active task')).toBeInTheDocument();
    expect(screen.queryByText('Hidden today task')).not.toBeInTheDocument();
    deadlinesView.unmount();
  });
});
