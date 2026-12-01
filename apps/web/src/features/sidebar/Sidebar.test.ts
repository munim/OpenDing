import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Area, Project, Task, ViewCounts } from '../../lib/engine/client';
import Sidebar from './Sidebar.svelte';

const baseCounts: ViewCounts = {
  inbox: 4,
  today: 3,
  upcoming: 2,
  anytime: 6,
  someday: 1,
  logbook: 5,
  trash: 2,
};

const areas: Area[] = [
  {
    id: 'area-work',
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
    id: 'proj-standalone',
    title: 'Launch Website',
    notes: '',
    area_id: null,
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
  {
    id: 'proj-work',
    title: 'Q4 Roadmap',
    notes: '',
    area_id: 'area-work',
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

const tasks: Task[] = [
  {
    id: 't-done',
    title: 'Wire tokens',
    notes: '',
    processing: 'processed',
    parent: { project: { project_id: 'proj-work', heading_id: null } },
    deadline: null,
    effort_minutes: 15,
    lifecycle: { status: 'completed', at: 1000 },
    logged_at: null,
    trashed_at: null,
    assignee_id: null,
    created_by: 'u1',
    updated_by: 'u1',
    completed_by: 'u1',
    repeat_occurrence: null,
    source_url: null,
    tag_ids: [],
    created_at: 1,
    updated_at: 1,
  },
  {
    id: 't-open',
    title: 'Ship desktop views',
    notes: '',
    processing: 'processed',
    parent: { project: { project_id: 'proj-work', heading_id: null } },
    deadline: null,
    effort_minutes: 30,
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
  },
];

describe('Sidebar & InlineListCreator', () => {
  afterEach(() => {
    cleanup();
  });

  it('renders system counts, crimson overdue dot, ProgressPie, and collapsible areas', async () => {
    const onNavigate = vi.fn();
    render(Sidebar, {
      props: {
        activeRoute: { kind: 'today' },
        counts: baseCounts,
        overdueTodayCount: 2,
        areas,
        projects,
        tasks,
        onNavigate,
        onOpenQuickFind: vi.fn(),
        onCreateProject: vi.fn(),
        onCreateArea: vi.fn(),
        onToggleTheme: vi.fn(),
        onOpenManageTags: vi.fn(),
        onOpenShortcuts: vi.fn(),
        onOpenPreferences: vi.fn(),
      },
    });

    expect(screen.getByTestId('quick-find-trigger')).toHaveTextContent('Jump or Run…');
    expect(screen.getByTestId('nav-count-inbox')).toHaveTextContent('4');
    expect(screen.getByTestId('nav-count-today')).toHaveTextContent('3');
    expect(screen.getByTestId('today-overdue-dot')).toBeInTheDocument();
    expect(screen.getByTestId('nav-count-trash')).toHaveTextContent('2');

    // Built-in date lists are fixed system lists
    expect(screen.getByTestId('nav-today')).toHaveAttribute('data-system-list', 'true');
    expect(screen.getByTestId('nav-upcoming')).toHaveAttribute('data-system-list', 'true');

    // Pruned v62 cutline: no Project Templates or Saved Perspectives buttons
    expect(screen.queryByTestId('nav-templates')).not.toBeInTheDocument();
    expect(screen.queryByText(/perspectives/i)).not.toBeInTheDocument();

    // Project renders SVG ProgressPie at 50% (1 done / 2 total)
    const workProjectBtn = screen.getByTestId('nav-project-proj-work');
    expect(workProjectBtn.querySelector('svg[data-progress="50"]')).not.toBeNull();

    // Collapsing area hides child project; expanding restores it
    await fireEvent.click(screen.getByTestId('toggle-area-area-work'));
    expect(screen.queryByTestId('nav-project-proj-work')).not.toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('toggle-area-area-work'));
    expect(screen.getByTestId('nav-project-proj-work')).toBeInTheDocument();

    // Navigating via sidebar items
    await fireEvent.click(screen.getByTestId('nav-inbox'));
    expect(onNavigate).toHaveBeenCalledWith({ kind: 'inbox' });
    await fireEvent.click(screen.getByTestId('nav-project-proj-work'));
    expect(onNavigate).toHaveBeenCalledWith({ kind: 'project', id: 'proj-work' });
  });

  it('creates Projects and Areas inline with zero modal dialogs', async () => {
    const onCreateProject = vi.fn();
    const onCreateArea = vi.fn();

    render(Sidebar, {
      props: {
        activeRoute: { kind: 'today' },
        counts: baseCounts,
        overdueTodayCount: 0,
        areas,
        projects,
        tasks,
        onNavigate: vi.fn(),
        onOpenQuickFind: vi.fn(),
        onCreateProject,
        onCreateArea,
        onToggleTheme: vi.fn(),
        onOpenManageTags: vi.fn(),
        onOpenShortcuts: vi.fn(),
        onOpenPreferences: vi.fn(),
      },
    });

    expect(screen.queryByTestId('today-overdue-dot')).not.toBeInTheDocument();

    // Open inline segmented creator
    await fireEvent.click(screen.getByTestId('new-list-trigger'));
    expect(screen.getByTestId('inline-list-creator')).toBeInTheDocument();
    expect(document.querySelector('dialog')).toBeNull();

    // Create a Project assigned to area-work
    await fireEvent.input(screen.getByTestId('rc-name'), { target: { value: 'Mobile Polish' } });
    await fireEvent.change(screen.getByTestId('rc-area'), { target: { value: 'area-work' } });
    await fireEvent.click(screen.getByTestId('rc-save'));

    expect(onCreateProject).toHaveBeenCalledWith({
      title: 'Mobile Polish',
      areaId: 'area-work',
    });

    // Reopen and switch to New Area tab
    await fireEvent.click(screen.getByTestId('new-list-trigger'));
    await fireEvent.click(screen.getByTestId('rc-tab-area'));
    await fireEvent.input(screen.getByTestId('rc-name'), { target: { value: 'Health' } });
    await fireEvent.click(screen.getByTestId('rc-save'));

    expect(onCreateArea).toHaveBeenCalledWith({ name: 'Health' });
  });

  it('forwards drag-and-drop task drops to onDropTask callback', async () => {
    const onDropTask = vi.fn();

    render(Sidebar, {
      props: {
        activeRoute: { kind: 'inbox' },
        counts: baseCounts,
        areas,
        projects,
        tasks,
        onNavigate: vi.fn(),
        onOpenQuickFind: vi.fn(),
        onCreateProject: vi.fn(),
        onCreateArea: vi.fn(),
        onToggleTheme: vi.fn(),
        onOpenManageTags: vi.fn(),
        onOpenShortcuts: vi.fn(),
        onOpenPreferences: vi.fn(),
        onDropTask,
      },
    });

    const todayItem = screen.getByTestId('nav-today');
    const dataTransfer = {
      getData: (mime: string) => (mime === 'text/opending-task-id' ? 't-open' : ''),
      dropEffect: 'move',
    };

    await fireEvent.dragOver(todayItem, { dataTransfer });
    await fireEvent.drop(todayItem, { dataTransfer });

    expect(onDropTask).toHaveBeenCalledWith({ kind: 'today' }, ['t-open']);
  });

  it('renders footer Sign in, Re-sign in, and signed-in account triggers when onOpenAuth is provided', async () => {
    const baseProps = {
      activeRoute: { kind: 'today' } as const,
      counts: baseCounts,
      areas,
      projects,
      tasks,
      onNavigate: vi.fn(),
      onOpenQuickFind: vi.fn(),
      onCreateProject: vi.fn(),
      onCreateArea: vi.fn(),
      onToggleTheme: vi.fn(),
      onOpenManageTags: vi.fn(),
      onOpenShortcuts: vi.fn(),
      onOpenPreferences: vi.fn(),
    };

    // Omitted when onOpenAuth not passed
    render(Sidebar, { props: baseProps });
    expect(screen.queryByTestId('sidebar-account-trigger')).not.toBeInTheDocument();
    cleanup();

    // Local-only -> Sign in
    const onOpenAuth = vi.fn();
    render(Sidebar, {
      props: {
        ...baseProps,
        authAccount: { mode: 'local-only' },
        onOpenAuth,
      },
    });
    const localBtn = screen.getByTestId('sidebar-account-trigger');
    expect(localBtn).toHaveAttribute('data-auth-state', 'local');
    expect(screen.getByTestId('sidebar-account-label')).toHaveTextContent('Sign in');
    await fireEvent.click(localBtn);
    expect(onOpenAuth).toHaveBeenCalledTimes(1);
    cleanup();

    // Auth expired -> Re-sign in
    render(Sidebar, {
      props: {
        ...baseProps,
        authAccount: { mode: 'auth-expired', expired: true },
        onOpenAuth,
      },
    });
    const expiredBtn = screen.getByTestId('sidebar-account-trigger');
    expect(expiredBtn).toHaveAttribute('data-auth-state', 'expired');
    expect(screen.getByTestId('sidebar-account-label')).toHaveTextContent('Re-sign in');
    cleanup();

    // Authenticated -> display name + email
    render(Sidebar, {
      props: {
        ...baseProps,
        authAccount: { mode: 'authenticated', displayName: 'Alice', email: 'alice@example.com' },
        onOpenAuth,
      },
    });
    const signedInBtn = screen.getByTestId('sidebar-account-trigger');
    expect(signedInBtn).toHaveAttribute('data-auth-state', 'signed-in');
    expect(screen.getByTestId('sidebar-account-label')).toHaveTextContent('Alice');
  });
});
