import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Area, Project, Task, UserTaskPlan } from '../../../lib/engine/client';
import type { ChecklistItemEntity } from '../../task-editor/model';
import type { TagEntity } from '../../views/model';
import CommandPalette from '../CommandPalette.svelte';
import ShortcutsHub from '../ShortcutsHub.svelte';
import { buildPaletteEntries, cycleScope, resolveTaskRoute } from '../search';
import { shouldTriggerTypeToSearch } from '../typeToSearch';

const TODAY = '2026-11-27';

function makeTask(overrides: Partial<Task> & { id: string; title: string }): Task {
  return {
    id: overrides.id,
    title: overrides.title,
    notes: overrides.notes ?? '',
    processing: overrides.processing ?? 'processed',
    parent: overrides.parent ?? null,
    deadline: overrides.deadline ?? null,
    effort_minutes: overrides.effort_minutes ?? null,
    lifecycle: overrides.lifecycle ?? { status: 'open' },
    logged_at: overrides.logged_at ?? null,
    trashed_at: overrides.trashed_at ?? null,
    assignee_id: null,
    created_by: 'user-1',
    updated_by: 'user-1',
    completed_by: null,
    repeat_occurrence: null,
    source_url: null,
    tag_ids: overrides.tag_ids ?? [],
    created_at: 1,
    updated_at: 1,
  };
}

function makeProject(overrides: Partial<Project> & { id: string; title: string }): Project {
  return {
    id: overrides.id,
    title: overrides.title,
    notes: overrides.notes ?? '',
    area_id: overrides.area_id ?? null,
    planning: overrides.planning ?? 'active',
    deadline: null,
    evening_intent: false,
    lifecycle: overrides.lifecycle ?? { status: 'open' },
    logged_at: overrides.logged_at ?? null,
    trashed_at: overrides.trashed_at ?? null,
    tag_ids: [],
    created_by: 'user-1',
    updated_by: 'user-1',
    created_at: 1,
    updated_at: 1,
  };
}

const SAMPLE_AREAS: Area[] = [
  {
    id: 'area-work',
    name: 'Engineering',
    tag_ids: [],
    created_by: 'user-1',
    updated_by: 'user-1',
    created_at: 1,
    updated_at: 1,
  },
];

const SAMPLE_PROJECTS: Project[] = [
  makeProject({
    id: 'proj-apollo',
    title: 'Apollo Launch',
    notes: 'Coordinate telemetry beacon calibration before lift-off',
    area_id: 'area-work',
  }),
];

const SAMPLE_TAGS: TagEntity[] = [
  { id: 'tag-urgent', name: 'urgent', parent_id: null, shortcut_slot: 1 },
  { id: 'tag-deep', name: 'deep-work', parent_id: null, shortcut_slot: 2 },
];

const SAMPLE_TASKS: Task[] = [
  makeTask({
    id: 't-open',
    title: 'Draft launch memo',
    notes: 'Include quarterly budget appendix',
    parent: { project: { project_id: 'proj-apollo', heading_id: null } },
    tag_ids: ['tag-urgent'],
  }),
  makeTask({
    id: 't-check',
    title: 'Prepare QA runbook',
    notes: '',
  }),
  makeTask({
    id: 't-logged',
    title: 'Archive legacy terraform state',
    notes: 'Completed migration last sprint',
    lifecycle: { status: 'completed', at: 1700000000000 },
    logged_at: 1700000000000,
  }),
];

const SAMPLE_PLANS: UserTaskPlan[] = [
  {
    user_id: 'user-1',
    task_id: 't-open',
    planning: { scheduled: TODAY },
    evening_intent: false,
    today_order: null,
    updated_at: 1,
  },
];

const SAMPLE_CHECKLISTS: ChecklistItemEntity[] = [
  {
    id: 'cl-1',
    task_id: 't-check',
    text: 'Verify zebra snapshot checksum',
    completed: false,
  },
];

afterEach(() => {
  cleanup();
});

describe('command-palette search (Stage 1 & Stage 2 Deep Search)', () => {
  it('filters entries cleanly by scope tab and cycles scopes in order', () => {
    expect(cycleScope('all', 1)).toBe('lists');
    expect(cycleScope('lists', 1)).toBe('tasks');
    expect(cycleScope('tasks', 1)).toBe('tags');
    expect(cycleScope('tags', 1)).toBe('actions');
    expect(cycleScope('actions', 1)).toBe('all');
    expect(cycleScope('all', -1)).toBe('actions');

    const listsOnly = buildPaletteEntries({
      query: '',
      scope: 'lists',
      deepSearch: false,
      tasks: SAMPLE_TASKS,
      plans: SAMPLE_PLANS,
      projects: SAMPLE_PROJECTS,
      areas: SAMPLE_AREAS,
      tags: SAMPLE_TAGS,
      checklistItems: SAMPLE_CHECKLISTS,
      todayIso: TODAY,
      userId: 'user-1',
      resolvedTheme: 'paper',
      focusMode: false,
      unloggedCompletedCount: 0,
    });
    expect(listsOnly.entries.some((e) => e.title === 'Apollo Launch' && e.progressPie !== undefined)).toBe(true);
    expect(listsOnly.entries.some((e) => e.title === 'Tomorrow')).toBe(true);
    expect(listsOnly.entries.some((e) => e.group === 'Commands')).toBe(false);

    const tagsOnly = buildPaletteEntries({
      query: '',
      scope: 'tags',
      deepSearch: false,
      tasks: SAMPLE_TASKS,
      plans: SAMPLE_PLANS,
      projects: SAMPLE_PROJECTS,
      areas: SAMPLE_AREAS,
      tags: SAMPLE_TAGS,
      checklistItems: SAMPLE_CHECKLISTS,
      todayIso: TODAY,
      userId: 'user-1',
      resolvedTheme: 'paper',
      focusMode: false,
      unloggedCompletedCount: 0,
    });
    expect(tagsOnly.entries.map((e) => e.title)).toEqual(['#deep-work', '#urgent']);

    const actionsOnly = buildPaletteEntries({
      query: '',
      scope: 'actions',
      deepSearch: false,
      tasks: SAMPLE_TASKS,
      plans: SAMPLE_PLANS,
      projects: SAMPLE_PROJECTS,
      areas: SAMPLE_AREAS,
      tags: SAMPLE_TAGS,
      checklistItems: SAMPLE_CHECKLISTS,
      todayIso: TODAY,
      userId: 'user-1',
      resolvedTheme: 'paper',
      focusMode: false,
      unloggedCompletedCount: 2,
    });
    expect(actionsOnly.entries.some((e) => e.command === 'quick-entry')).toBe(true);
    expect(actionsOnly.entries.some((e) => e.command === 'focus-mode')).toBe(true);
    expect(actionsOnly.entries.some((e) => e.command === 'log-completed')).toBe(true);
    expect(actionsOnly.entries.some((e) => e.command === 'switch-theme')).toBe(true);
    expect(actionsOnly.entries.some((e) => e.command === 'toggle-overdue-style')).toBe(true);
    expect(actionsOnly.entries.some((e) => e.command === 'new-project')).toBe(true);
    expect(actionsOnly.entries.some((e) => e.command === 'new-area')).toBe(true);
    expect(actionsOnly.entries.some((e) => e.command === 'manage-tags')).toBe(true);
    expect(actionsOnly.entries.some((e) => e.command === 'shortcuts')).toBe(true);

    const overdueCmdCheckbox = actionsOnly.entries.find(
      (e) => e.command === 'toggle-overdue-style',
    );
    expect(overdueCmdCheckbox).toMatchObject({
      title: 'Toggle Overdue Style',
      meta: 'Checkbox & Age',
    });

    const overdueSublineSearch = buildPaletteEntries({
      query: 'overdue',
      scope: 'all',
      deepSearch: false,
      tasks: SAMPLE_TASKS,
      plans: SAMPLE_PLANS,
      projects: SAMPLE_PROJECTS,
      areas: SAMPLE_AREAS,
      tags: SAMPLE_TAGS,
      checklistItems: SAMPLE_CHECKLISTS,
      todayIso: TODAY,
      userId: 'user-1',
      resolvedTheme: 'paper',
      overdueStyle: 'subline',
      focusMode: false,
      unloggedCompletedCount: 0,
    });
    expect(
      overdueSublineSearch.entries.find((e) => e.command === 'toggle-overdue-style'),
    ).toMatchObject({
      title: 'Toggle Overdue Style',
      meta: 'Sub-line Context',
    });

    for (const term of ['carried over', 'section', 'reschedule']) {
      const overdueSectionSearch = buildPaletteEntries({
        query: term,
        scope: 'all',
        deepSearch: false,
        tasks: SAMPLE_TASKS,
        plans: SAMPLE_PLANS,
        projects: SAMPLE_PROJECTS,
        areas: SAMPLE_AREAS,
        tags: SAMPLE_TAGS,
        checklistItems: SAMPLE_CHECKLISTS,
        todayIso: TODAY,
        userId: 'user-1',
        resolvedTheme: 'paper',
        overdueStyle: 'section',
        focusMode: false,
        unloggedCompletedCount: 0,
      });
      expect(
        overdueSectionSearch.entries.find((e) => e.command === 'toggle-overdue-style'),
      ).toMatchObject({
        title: 'Toggle Overdue Style',
        meta: 'Carried Over Section',
      });
    }
  });

  it('Stage 1 matches open titles/tags only; Stage 2 Deep Search matches task notes, project notes, checklist text, and Logbook history', () => {
    const base = {
      scope: 'all' as const,
      tasks: SAMPLE_TASKS,
      plans: SAMPLE_PLANS,
      projects: SAMPLE_PROJECTS,
      areas: SAMPLE_AREAS,
      tags: SAMPLE_TAGS,
      checklistItems: SAMPLE_CHECKLISTS,
      todayIso: TODAY,
      userId: 'user-1',
      resolvedTheme: 'paper' as const,
      focusMode: false,
      unloggedCompletedCount: 0,
    };

    // Task notes match only in Stage 2
    const noteS1 = buildPaletteEntries({ ...base, query: 'appendix', deepSearch: false });
    expect(noteS1.entries.some((e) => e.taskId === 't-open')).toBe(false);
    expect(noteS1.canDeepSearch).toBe(true);

    const noteS2 = buildPaletteEntries({ ...base, query: 'appendix', deepSearch: true });
    expect(noteS2.entries.some((e) => e.taskId === 't-open' && e.matchHint?.includes('Note:'))).toBe(true);

    // Checklist text match only in Stage 2
    const clS1 = buildPaletteEntries({ ...base, query: 'zebra', deepSearch: false });
    expect(clS1.entries.some((e) => e.taskId === 't-check')).toBe(false);

    const clS2 = buildPaletteEntries({ ...base, query: 'zebra', deepSearch: true });
    expect(clS2.entries.some((e) => e.taskId === 't-check' && e.matchHint?.includes('Checklist:'))).toBe(true);

    // Project notes match only in Stage 2
    const projNoteS1 = buildPaletteEntries({ ...base, query: 'beacon', deepSearch: false });
    expect(projNoteS1.entries.some((e) => e.id === 'project:proj-apollo')).toBe(false);

    const projNoteS2 = buildPaletteEntries({ ...base, query: 'beacon', deepSearch: true });
    expect(projNoteS2.entries.some((e) => e.id === 'project:proj-apollo' && e.meta === 'Project · Notes')).toBe(true);

    // Logbook history match only in Stage 2
    const logS1 = buildPaletteEntries({ ...base, query: 'terraform', deepSearch: false });
    expect(logS1.entries.some((e) => e.taskId === 't-logged')).toBe(false);

    const logS2 = buildPaletteEntries({ ...base, query: 'terraform', deepSearch: true });
    expect(logS2.entries.some((e) => e.taskId === 't-logged' && e.meta === 'Logbook')).toBe(true);
  });

  it('excludes unlogged archived-heading tasks from search and project progress while preserving logged tasks for deep Logbook search', () => {
    const archivedHeadingIds = new Set(['h-archived']);
    const tasks: Task[] = [
      makeTask({
        id: 't-active',
        title: 'Visible launch step',
        parent: { project: { project_id: 'proj-apollo', heading_id: null } },
      }),
      makeTask({
        id: 't-arch-open',
        title: 'Hidden archived phantom',
        notes: 'secret archived note token',
        parent: { project: { project_id: 'proj-apollo', heading_id: 'h-archived' } },
      }),
      makeTask({
        id: 't-arch-done-unlogged',
        title: 'Hidden archived finished',
        lifecycle: { status: 'completed', at: 1700000000000 },
        logged_at: null,
        parent: { project: { project_id: 'proj-apollo', heading_id: 'h-archived' } },
      }),
      makeTask({
        id: 't-arch-logged',
        title: 'Logged archived milestone',
        notes: 'historical archived log entry',
        lifecycle: { status: 'completed', at: 1700000000000 },
        logged_at: 1700000000000,
        parent: { project: { project_id: 'proj-apollo', heading_id: 'h-archived' } },
      }),
    ];

    const base = {
      scope: 'all' as const,
      tasks,
      plans: [],
      projects: SAMPLE_PROJECTS,
      areas: SAMPLE_AREAS,
      tags: SAMPLE_TAGS,
      checklistItems: [],
      archivedHeadingIds,
      todayIso: TODAY,
      userId: 'user-1',
      resolvedTheme: 'paper' as const,
      focusMode: false,
      unloggedCompletedCount: 0,
    };

    // Project progress in palette excludes unlogged archived-heading tasks (only 1 open task, ratio 0)
    const projResult = buildPaletteEntries({ ...base, scope: 'lists', query: 'Apollo', deepSearch: false });
    const projEntry = projResult.entries.find((e) => e.id === 'project:proj-apollo');
    expect(projEntry?.meta).toBe('Project · 1 open');
    expect(projEntry?.progressPie).toBe(0);

    // Stage 1 and Stage 2 Deep Search exclude unlogged archived-heading tasks (open & completed)
    expect(
      buildPaletteEntries({ ...base, query: 'phantom', deepSearch: false }).entries.some(
        (e) => e.taskId === 't-arch-open',
      ),
    ).toBe(false);
    expect(
      buildPaletteEntries({ ...base, query: 'secret archived', deepSearch: true }).entries.some(
        (e) => e.taskId === 't-arch-open',
      ),
    ).toBe(false);
    expect(
      buildPaletteEntries({ ...base, query: 'Hidden archived finished', deepSearch: true }).entries.some(
        (e) => e.taskId === 't-arch-done-unlogged',
      ),
    ).toBe(false);

    // Logged task under archived heading is excluded in Stage 1, but preserved in Stage 2 Deep Search
    expect(
      buildPaletteEntries({ ...base, query: 'Logged archived milestone', deepSearch: false }).entries.some(
        (e) => e.taskId === 't-arch-logged',
      ),
    ).toBe(false);
    expect(
      buildPaletteEntries({ ...base, query: 'Logged archived milestone', deepSearch: true }).entries.some(
        (e) => e.taskId === 't-arch-logged' && e.meta === 'Logbook',
      ),
    ).toBe(true);
  });

  it('resolves routes for tasks across Inbox, Today, Project, Upcoming, Someday, and Logbook', () => {
    expect(resolveTaskRoute(makeTask({ id: 'a', title: 'A', processing: 'inbox' }), undefined, TODAY)).toEqual({
      kind: 'inbox',
    });
    expect(resolveTaskRoute(SAMPLE_TASKS[0]!, SAMPLE_PLANS[0], TODAY)).toEqual({ kind: 'today' });
    expect(resolveTaskRoute(SAMPLE_TASKS[2]!, undefined, TODAY)).toEqual({ kind: 'logbook' });
    // Unlogged completed task stays in its active view (Today/Project), NOT Logbook
    expect(
      resolveTaskRoute(
        makeTask({
          id: 'unlogged-done',
          title: 'Finished in place',
          lifecycle: { status: 'completed', at: 1700000000000 },
          logged_at: null,
        }),
        {
          user_id: 'user-1',
          task_id: 'unlogged-done',
          planning: { scheduled: TODAY },
          evening_intent: false,
          today_order: null,
          updated_at: 1,
        },
        TODAY,
      ),
    ).toEqual({ kind: 'today' });
    expect(
      resolveTaskRoute(
        makeTask({
          id: 'unlogged-proj-done',
          title: 'Done in project',
          parent: { project: { project_id: 'proj-apollo', heading_id: null } },
          lifecycle: { status: 'completed', at: 1700000000000 },
          logged_at: null,
        }),
        undefined,
        TODAY,
      ),
    ).toEqual({ kind: 'project', id: 'proj-apollo' });
    expect(
      resolveTaskRoute(
        makeTask({ id: 's', title: 'S' }),
        { user_id: 'u', task_id: 's', planning: 'someday', evening_intent: false, today_order: null, updated_at: 1 },
        TODAY,
      ),
    ).toEqual({ kind: 'someday' });
  });
});

describe('global type-to-search gating', () => {
  it('allows printable characters outside editable inputs while respecting reserved shortcuts', () => {
    const body = document.body;

    const printable = new KeyboardEvent('keydown', { key: 'a', bubbles: true });
    Object.defineProperty(printable, 'target', { value: body });
    expect(shouldTriggerTypeToSearch(printable)).toBe(true);

    // Reserved single-key shortcuts must not trigger type-to-search
    for (const reserved of ['f', 'F', 't', '?', '/', '1', '6']) {
      const ev = new KeyboardEvent('keydown', { key: reserved, bubbles: true });
      Object.defineProperty(ev, 'target', { value: body });
      expect(shouldTriggerTypeToSearch(ev)).toBe(false);
    }

    // Modifier combos must not trigger
    const cmdK = new KeyboardEvent('keydown', { key: 'k', metaKey: true, bubbles: true });
    Object.defineProperty(cmdK, 'target', { value: body });
    expect(shouldTriggerTypeToSearch(cmdK)).toBe(false);

    // Editable targets must not trigger
    const input = document.createElement('input');
    const inInput = new KeyboardEvent('keydown', { key: 'a', bubbles: true });
    Object.defineProperty(inInput, 'target', { value: input });
    expect(shouldTriggerTypeToSearch(inInput)).toBe(false);

    // Blocked state must not trigger
    expect(shouldTriggerTypeToSearch(printable, { isBlocked: true })).toBe(false);
  });
});

describe('CommandPalette & ShortcutsHub Svelte components', () => {
  it('supports scope tabs, keyboard nav, Continue Search Deep Search, and command execution', async () => {
    const onNavigate = vi.fn();
    const onSelectTask = vi.fn();
    const onRunCommand = vi.fn();

    render(CommandPalette, {
      props: {
        open: true,
        tasks: SAMPLE_TASKS,
        plans: SAMPLE_PLANS,
        projects: SAMPLE_PROJECTS,
        areas: SAMPLE_AREAS,
        tags: SAMPLE_TAGS,
        checklistItems: SAMPLE_CHECKLISTS,
        todayIso: TODAY,
        userId: 'user-1',
        resolvedTheme: 'paper',
        focusMode: false,
        onNavigate,
        onSelectTask,
        onRunCommand,
      },
    });

    const sheet = screen.getByTestId('command-palette');
    const input = screen.getByTestId('command-palette-input') as HTMLInputElement;

    // Footer shows quiet ⌘K hint
    expect(screen.getByTestId('command-palette-footer')).toHaveTextContent('⌘K');

    // Calm inset highlight starts on index 0 and moves cleanly via ArrowDown / ArrowUp
    const initialItems = screen.getAllByRole('option');
    expect(initialItems.length).toBeGreaterThan(1);
    expect(initialItems[0]).toHaveClass('pal-item', 'active');
    expect(initialItems[0]).toHaveAttribute('data-pal-active', 'true');
    expect(initialItems[0]).toHaveAttribute('aria-selected', 'true');
    expect(initialItems[1]).toHaveAttribute('data-pal-active', 'false');

    await fireEvent.keyDown(sheet, { key: 'ArrowDown' });
    expect(initialItems[0]).toHaveAttribute('data-pal-active', 'false');
    expect(initialItems[1]).toHaveClass('pal-item', 'active');
    expect(initialItems[1]).toHaveAttribute('data-pal-active', 'true');
    expect(initialItems[1]).toHaveAttribute('aria-selected', 'true');

    await fireEvent.keyDown(sheet, { key: 'ArrowUp' });
    expect(initialItems[0]).toHaveAttribute('data-pal-active', 'true');

    // Tab cycles scope from All -> Lists & Projects
    await fireEvent.keyDown(sheet, { key: 'Tab' });
    expect(screen.getByTestId('pal-scope-lists')).toHaveAttribute('aria-selected', 'true');

    // Switch back to All, type query matching only checklist text, then click Continue Search…
    await fireEvent.click(screen.getByTestId('pal-scope-all'));
    await fireEvent.input(input, { target: { value: 'zebra' } });
    expect(screen.queryByTestId('pal-item-task:t-check')).toBeNull();

    const continueBtn = screen.getByTestId('pal-continue-search');
    await fireEvent.click(continueBtn);

    expect(screen.getByTestId('pal-deep-badge')).toBeInTheDocument();
    expect(screen.getByTestId('pal-item-task:t-check')).toBeInTheDocument();

    // Pressing Enter activates the highlighted matched task
    await fireEvent.keyDown(sheet, { key: 'Enter' });
    expect(onSelectTask).toHaveBeenCalledWith('t-check');
  });

  it('finds and executes Toggle Overdue Style command in CommandPalette', async () => {
    const onRunCommand = vi.fn();
    render(CommandPalette, {
      props: {
        open: true,
        tasks: SAMPLE_TASKS,
        plans: SAMPLE_PLANS,
        projects: SAMPLE_PROJECTS,
        areas: SAMPLE_AREAS,
        tags: SAMPLE_TAGS,
        checklistItems: SAMPLE_CHECKLISTS,
        todayIso: TODAY,
        userId: 'user-1',
        resolvedTheme: 'paper',
        overdueStyle: 'checkbox',
        focusMode: false,
        onNavigate: vi.fn(),
        onSelectTask: vi.fn(),
        onRunCommand,
      },
    });

    const input = screen.getByTestId('command-palette-input');
    await fireEvent.input(input, { target: { value: 'carried over' } });
    const cmdRow = screen.getByTestId('pal-item-cmd:toggle-overdue-style');
    expect(cmdRow).toHaveTextContent('Toggle Overdue Style');
    expect(cmdRow).toHaveTextContent('Checkbox & Age');

    await fireEvent.click(cmdRow);
    expect(onRunCommand).toHaveBeenCalledWith('toggle-overdue-style');
  });

  it('renders ShortcutsHub with Back navigation', async () => {
    const onBack = vi.fn();
    render(ShortcutsHub, { props: { backLabel: 'Back to Today', onBack } });

    expect(screen.getByTestId('shortcuts-hub')).toBeInTheDocument();
    expect(screen.getByText('Keyboard Shortcuts')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('shortcuts-back'));
    expect(onBack).toHaveBeenCalledTimes(1);
  });
});
