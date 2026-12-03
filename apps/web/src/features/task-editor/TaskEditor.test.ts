import { fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet, tick, type Snippet } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { clearFieldDraft, loadFieldDraft, makeDraftKey, saveFieldDraft } from '../../lib/drafts';
import type { Area, EngineClient, Project, Task, UserTaskPlan } from '../../lib/engine/client';
import { overdueStyle } from '../../lib/ui/overdueStyle.svelte';
import { viewport } from '../../lib/ui/viewport.svelte';
import type { HeadingEntity, RepeatTemplateEntity, TagEntity, TaskRowContext } from '../views/model';
import ViewsTaskRow from '../views/TaskRow.svelte';
import taskEditorCardSource from './TaskEditorCard.svelte?raw';
import taskRowSource from './TaskRow.svelte?raw';
import {
  absorbLiveTitleTokens,
  buildMoveDestinations,
  buildTagTree,
  computeCarriedOverBadge,
  computeDeadlineBadge,
  computeTaskOverdueState,
  diffIsoDateDays,
  flattenTagTree,
  getDescendantTagIds,
  splitDirectAndInheritedTags,
  type ChecklistItemEntity,
} from './model';
import TagManagerView from './TagManagerView.svelte';
import TaskEditorCard, { type ChecklistSlotProps, type NotesSlotProps } from './TaskEditorCard.svelte';
import TaskRowSlotHarness from './TaskRowSlotHarness.svelte';
import { TaskUndoStack } from './undo';

const TODAY = '2026-11-27';

function makeTask(overrides: Partial<Task> = {}): Task {
  return {
    id: overrides.id ?? 't-1',
    title: overrides.title ?? 'Draft architecture spec',
    notes: overrides.notes ?? '',
    processing: overrides.processing ?? 'processed',
    parent: overrides.parent ?? null,
    deadline: overrides.deadline ?? null,
    effort_minutes: overrides.effort_minutes ?? null,
    lifecycle: overrides.lifecycle ?? { status: 'open' },
    logged_at: overrides.logged_at ?? null,
    trashed_at: overrides.trashed_at ?? null,
    assignee_id: null,
    created_by: 'u-1',
    updated_by: 'u-1',
    completed_by: null,
    repeat_occurrence: overrides.repeat_occurrence ?? null,
    source_url: null,
    tag_ids: overrides.tag_ids ?? [],
    created_at: 1,
    updated_at: 1,
  };
}

function makePlan(overrides: Partial<UserTaskPlan> = {}): UserTaskPlan {
  return {
    user_id: 'u-1',
    task_id: overrides.task_id ?? 't-1',
    planning: overrides.planning ?? { scheduled: TODAY },
    evening_intent: overrides.evening_intent ?? false,
    today_order: null,
    updated_at: 1,
  };
}

const SAMPLE_AREAS: Area[] = [
  {
    id: 'a-work',
    name: 'Work',
    tag_ids: ['tag-work'],
    created_by: 'u-1',
    updated_by: 'u-1',
    created_at: 1,
    updated_at: 1,
  },
];

const SAMPLE_PROJECTS: Project[] = [
  {
    id: 'p-launch',
    title: 'OpenDing Desktop Launch Milestone v1',
    notes: '',
    area_id: 'a-work',
    planning: 'active',
    deadline: null,
    evening_intent: false,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    tag_ids: ['tag-release'],
    created_by: 'u-1',
    updated_by: 'u-1',
    created_at: 1,
    updated_at: 1,
  },
];

const SAMPLE_HEADINGS: HeadingEntity[] = [
  {
    id: 'h-qa',
    project_id: 'p-launch',
    title: 'QA & Verification',
    archived_at: null,
  },
];

const SAMPLE_TAGS: TagEntity[] = [
  { id: 'tag-work', name: 'work', parent_id: null, shortcut_slot: 1 },
  { id: 'tag-release', name: 'release', parent_id: 'tag-work', shortcut_slot: 2 },
  { id: 'tag-deep', name: '#deep', parent_id: null, shortcut_slot: null },
];

describe('task-editor pure model helpers', () => {
  it('absorbs #tag and ~effort tokens while preserving URLs with #anchor', () => {
    const res = absorbLiveTitleTokens(
      'Check https://docs.rs/opending#section-2 #urgent ~15m ',
    );
    expect(res.title.trim()).toBe('Check https://docs.rs/opending#section-2');
    expect(res.absorbedTags).toEqual(['urgent']);
    expect(res.absorbedEffortMinutes).toBe(15);

    const hours = absorbLiveTitleTokens('Deep review ~1.5h ');
    expect(hours.title.trim()).toBe('Deep review');
    expect(hours.absorbedEffortMinutes).toBe(90);

    // Token without trailing whitespace is not absorbed mid-typing
    const typing = absorbLiveTitleTokens('Draft spec #urg');
    expect(typing.absorbedTags).toEqual([]);
    expect(typing.title).toBe('Draft spec #urg');
  });

  it('computes deadline badges for overdue, today, soon, and far dates', () => {
    expect(computeDeadlineBadge('2026-11-25', TODAY)).toMatchObject({
      label: '2d overdue',
      tone: 'overdue',
    });
    expect(computeDeadlineBadge(TODAY, TODAY)).toMatchObject({
      label: 'Today',
      tone: 'today',
    });
    expect(computeDeadlineBadge('2026-11-30', TODAY)).toMatchObject({
      label: '3d left',
      tone: 'soon',
    });
    expect(computeDeadlineBadge('2026-12-15', TODAY)).toMatchObject({
      label: '2026-12-15',
      tone: 'normal',
    });
    expect(computeDeadlineBadge('invalid-date', TODAY)).toBeNull();
  });

  it('computes carried-over start-date age and overdue state safely across boundaries and lifecycle states', () => {
    const openTask = makeTask({ id: 't-open' });

    // Boundary: scheduled today or in the future -> not carried over
    expect(computeCarriedOverBadge(openTask, makePlan({ planning: { scheduled: TODAY } }), TODAY)).toBeNull();
    expect(computeCarriedOverBadge(openTask, makePlan({ planning: { scheduled: '2026-11-28' } }), TODAY)).toBeNull();
    expect(computeCarriedOverBadge(openTask, makePlan({ planning: 'active' }), TODAY)).toBeNull();
    expect(computeCarriedOverBadge(openTask, undefined, TODAY)).toBeNull();

    // 1 day overdue -> "Yesterday", >=2 days -> "Nd overdue"
    expect(
      computeCarriedOverBadge(openTask, makePlan({ planning: { scheduled: '2026-11-26' } }), TODAY),
    ).toMatchObject({
      startDaysOverdue: 1,
      scheduledIso: '2026-11-26',
      label: 'Yesterday',
    });
    expect(
      computeCarriedOverBadge(openTask, makePlan({ planning: { scheduled: '2026-11-25' } }), TODAY),
    ).toMatchObject({
      startDaysOverdue: 2,
      scheduledIso: '2026-11-25',
      label: '2d overdue',
    });
    expect(
      computeCarriedOverBadge(openTask, makePlan({ planning: { scheduled: '2026-11-22' } }), TODAY),
    ).toMatchObject({
      startDaysOverdue: 5,
      label: '5d overdue',
    });

    // DST / year-boundary / invalid ISO date safety
    expect(diffIsoDateDays('2026-03-09', '2026-03-07')).toBe(2);
    expect(diffIsoDateDays('2027-01-01', '2026-12-31')).toBe(1);
    expect(diffIsoDateDays('2026-02-30', TODAY)).toBeNull();
    expect(computeCarriedOverBadge(openTask, makePlan({ planning: { scheduled: '2026-02-30' } }), TODAY)).toBeNull();

    // Distinguishes carried-over start date vs missed deadline when both or either occur
    const bothTask = makeTask({ id: 't-both', deadline: '2026-11-24' });
    const bothState = computeTaskOverdueState(
      bothTask,
      makePlan({ task_id: 't-both', planning: { scheduled: '2026-11-26' } }),
      TODAY,
    );
    expect(bothState).toMatchObject({
      startDaysOverdue: 1,
      isDeadlineOverdue: true,
      deadlineDaysOverdue: 3,
      isOverdue: true,
    });
    expect(bothState.carriedOver?.label).toBe('Yesterday');

    // Completed, canceled, logged, and trashed tasks NEVER compute as overdue
    const pastPlan = makePlan({ planning: { scheduled: '2026-11-20' } });
    for (const suppressed of [
      makeTask({ deadline: '2026-11-21', lifecycle: { status: 'completed', at: 100 } }),
      makeTask({ deadline: '2026-11-21', lifecycle: { status: 'canceled', at: 100 } }),
      makeTask({ deadline: '2026-11-21', logged_at: 100 }),
      makeTask({ deadline: '2026-11-21', trashed_at: 100 }),
    ]) {
      expect(computeCarriedOverBadge(suppressed, pastPlan, TODAY)).toBeNull();
      expect(computeTaskOverdueState(suppressed, pastPlan, TODAY)).toEqual({
        carriedOver: null,
        startDaysOverdue: 0,
        isDeadlineOverdue: false,
        deadlineDaysOverdue: 0,
        isOverdue: false,
      });
    }
  });

  it('splits direct and inherited tags with zero duplicates', () => {
    const task = makeTask({
      parent: { project: { project_id: 'p-launch', heading_id: 'h-qa' } },
      tag_ids: ['tag-deep', 'tag-release'],
    });
    const projectMap = new Map(SAMPLE_PROJECTS.map((p) => [p.id, p]));
    const areaMap = new Map(SAMPLE_AREAS.map((a) => [a.id, a]));
    const split = splitDirectAndInheritedTags(task, SAMPLE_TAGS, projectMap, areaMap);
    expect(split.direct.map((t) => t.id)).toEqual(['tag-deep', 'tag-release']);
    expect(split.inherited.map((t) => t.id)).toEqual(['tag-work']);
  });

  it('builds MovePicker destinations with auto-surfaced Headings and create-on-move', () => {
    const headingSearch = buildMoveDestinations(
      SAMPLE_AREAS,
      SAMPLE_PROJECTS,
      SAMPLE_HEADINGS,
      'QA',
    );
    expect(headingSearch.items.some((i) => i.kind === 'heading' && i.id === 'h-qa')).toBe(true);
    expect(headingSearch.canCreateProject).toBe(true);

    const exactProject = buildMoveDestinations(
      SAMPLE_AREAS,
      SAMPLE_PROJECTS,
      SAMPLE_HEADINGS,
      'OpenDing Desktop Launch Milestone v1',
    );
    expect(exactProject.canCreateProject).toBe(false);
  });

  it('replays undo entries through EngineClient.dispatch', async () => {
    const dispatch = vi.fn().mockResolvedValue({});
    const mockClient = { dispatch } as unknown as EngineClient;
    const stack = new TaskUndoStack();
    stack.push({
      label: 'edit title',
      inverseActions: [
        {
          type: 'update_task_content',
          task_id: 't-1',
          title: 'Original',
          notes: '',
          assignee_id: 'unchanged',
          source_url: 'unchanged',
        },
      ],
    });
    expect(stack.canUndo).toBe(true);
    const undone = await stack.undo(mockClient);
    expect(undone).toBe('edit title');
    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(stack.canUndo).toBe(false);
  });

  it('undoes a specific entry via undoEntry without popping newer entries and ignores duplicate undo', async () => {
    const dispatch = vi.fn().mockResolvedValue({});
    const mockClient = { dispatch } as unknown as EngineClient;
    const stack = new TaskUndoStack();
    const headingEntry = {
      label: 'archive heading "Old"',
      inverseActions: [{ type: 'unarchive_heading' as const, heading_id: 'h-1' }],
    };
    const newerEntry = {
      label: 'edit title',
      inverseActions: [
        {
          type: 'update_task_content' as const,
          task_id: 't-1',
          title: 'Original',
          notes: '',
          assignee_id: 'unchanged' as const,
          source_url: 'unchanged' as const,
        },
      ],
    };
    stack.push(headingEntry);
    stack.push(newerEntry);

    // Targeted undo pops headingEntry only; newerEntry stays on stack
    expect(await stack.undoEntry(mockClient, headingEntry)).toBe('archive heading "Old"');
    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch).toHaveBeenCalledWith({ type: 'unarchive_heading', heading_id: 'h-1' });
    expect(stack.peek()).toBe(newerEntry);

    // Second targeted undo for the same entry is a no-op
    expect(await stack.undoEntry(mockClient, headingEntry)).toBeNull();
    expect(dispatch).toHaveBeenCalledTimes(1);

    // Top-of-stack undo still undoes newerEntry; targeted undo afterwards is also a no-op
    expect(await stack.undo(mockClient)).toBe('edit title');
    expect(await stack.undoEntry(mockClient, newerEntry)).toBeNull();
    expect(dispatch).toHaveBeenCalledTimes(2);
    expect(stack.canUndo).toBe(false);
  });

  it('emits unvisited cycle nodes as roots in buildTagTree and computes descendants safely', () => {
    const cyclicTags: TagEntity[] = [
      { id: 'c-a', name: 'alpha', parent_id: 'c-b', shortcut_slot: null },
      { id: 'c-b', name: 'beta', parent_id: 'c-a', shortcut_slot: null },
      { id: 'c-ok', name: 'gamma', parent_id: null, shortcut_slot: null },
    ];
    const flat = flattenTagTree(buildTagTree(cyclicTags));
    expect(flat.map((n) => n.tag.id).sort()).toEqual(['c-a', 'c-b', 'c-ok']);
    expect(getDescendantTagIds('c-a', cyclicTags)).toEqual(new Set(['c-b']));
  });
});

describe('TaskRow (v54 spine-aligned)', () => {
  it('renders outer-rail grip, notes glyph, checklist badge + peek slot, zero duplicate ##, dashed inherited tags, and keyboard controls', async () => {
    const task = makeTask({
      id: 't-row',
      title: 'Review release checklist',
      notes: 'Some markdown notes',
      effort_minutes: 30,
      deadline: '2026-11-30',
      parent: { project: { project_id: 'p-launch', heading_id: 'h-qa' } },
      tag_ids: ['tag-deep'],
    });
    const checklistItems: ChecklistItemEntity[] = [
      { id: 'c1', task_id: 't-row', text: 'Verify build', completed: true },
      { id: 'c2', task_id: 't-row', text: 'Run smoke tests', completed: false },
    ];
    const ctx: TaskRowContext = {
      task,
      plan: makePlan({ task_id: 't-row' }),
      project: SAMPLE_PROJECTS[0],
      tags: SAMPLE_TAGS,
      isEvening: false,
      isOverdue: false,
      isToday: true,
      showProjectBadge: true,
    };

    const onSelect = vi.fn();
    const onExpand = vi.fn();
    const onToggleComplete = vi.fn();
    const onNavigateRow = vi.fn();

    render(TaskRowSlotHarness, {
      props: {
        context: ctx,
        todayIso: TODAY,
        projects: SAMPLE_PROJECTS,
        areas: SAMPLE_AREAS,
        checklistItems,
        onSelect,
        onExpand,
        onToggleComplete,
        onNavigateRow,
      },
    });

    expect(screen.getByTestId('drag-grip-t-row')).toBeInTheDocument();
    expect(screen.getByTestId('notes-glyph-t-row')).toBeInTheDocument();
    expect(screen.getByTestId('effort-chip-t-row')).toHaveTextContent('30m');
    expect(screen.getByTestId('row-deadline-t-row')).toHaveTextContent('3d left');

    // Direct tag has single '#' (zero duplicate '##')
    const directTag = screen.getByTestId('row-tag-deep');
    expect(directTag.textContent?.replace(/\s+/g, '')).toBe('#deep');

    // Inherited tag has dashed styling class
    const inheritedTag = screen.getByTestId('row-inherited-tag-work');
    expect(inheritedTag).toHaveClass('inherited');

    // Clickable inline checklist badge toggles checklistPeek slot
    const chkBtn = screen.getByTestId('inline-chk-btn-t-row');
    expect(chkBtn).toHaveTextContent('1/2');
    expect(chkBtn.querySelector('svg')).toHaveAttribute('data-icon', 'checklist');
    expect(screen.queryByTestId('mounted-checklist-peek')).not.toBeInTheDocument();
    await fireEvent.click(chkBtn);
    expect(screen.getByTestId('mounted-checklist-peek')).toHaveTextContent('Verify build');

    // Single click selects without opening editor; double-click opens editor
    const row = screen.getByTestId('engine-task-row');
    await fireEvent.click(row);
    expect(onSelect).toHaveBeenCalledWith('t-row', 'click');
    expect(onExpand).not.toHaveBeenCalled();

    await fireEvent.dblClick(row);
    expect(onExpand).toHaveBeenCalledWith('t-row');

    onExpand.mockClear();

    // Hover "Edit task" (•••) button still expands on single click
    await fireEvent.click(screen.getByTestId('row-more-btn-t-row'));
    expect(onExpand).toHaveBeenCalledWith('t-row');

    onExpand.mockClear();

    // Keyboard: ArrowDown, Space (bubbles to Quick Entry router), Enter
    await fireEvent.keyDown(row, { key: 'ArrowDown' });
    expect(onNavigateRow).toHaveBeenCalledWith('down', 't-row');
    const spaceEvent = new KeyboardEvent('keydown', { key: ' ', bubbles: true, cancelable: true });
    row.dispatchEvent(spaceEvent);
    expect(spaceEvent.defaultPrevented).toBe(false);
    expect(onToggleComplete).not.toHaveBeenCalled();
    // Checkbox button still toggles completion
    const checkbox = screen.getByRole('button', { name: /^Complete "/i });
    await fireEvent.click(checkbox);
    expect(onToggleComplete).toHaveBeenCalledWith('t-row');
    await fireEvent.keyDown(row, { key: 'Enter' });
    expect(onExpand).toHaveBeenCalledWith('t-row');
  });

  it('renders switchable checkbox, subline, and section overdue cues with deadline priority, and suppresses closed/logged/trashed tasks', async () => {
    overdueStyle.setStyle('checkbox');
    try {
      // 1. Default checkbox mode: warm-amber checkbox outline + compact right-aligned age (no row red tint or pill)
      const yesterdayTask = makeTask({ id: 't-yest', title: 'Follow up with vendor' });
      const yestView = render(TaskRowSlotHarness, {
        props: {
          context: {
            task: yesterdayTask,
            plan: makePlan({ task_id: 't-yest', planning: { scheduled: '2026-11-26' } }),
            tags: [],
            isEvening: false,
            isOverdue: true,
            isToday: true,
          },
          todayIso: TODAY,
          checklistItems: [],
        },
      });
      const yestRow = screen.getByTestId('engine-task-row');
      expect(yestRow).not.toHaveClass('is-overdue');
      expect(yestRow).toHaveAttribute('data-overdue', 'true');
      expect(yestRow).toHaveAttribute('data-overdue-style', 'checkbox');
      const yestChk = yestRow.querySelector('button.chk')!;
      expect(yestChk).toHaveClass('is-overdue-amber');
      expect(yestChk).not.toHaveClass('is-overdue-deadline');
      expect(yestChk).toHaveAttribute('data-overdue-tone', 'amber');
      const yestAge = screen.getByTestId('row-overdue-age-t-yest');
      expect(yestAge).toHaveTextContent('1d');
      expect(yestAge).toHaveAttribute('title', 'Scheduled for 2026-11-26');
      expect(yestAge).toHaveAttribute('aria-label', 'Carried over from yesterday (2026-11-26)');
      expect(screen.queryByTestId('row-overdue-subline-t-yest')).not.toBeInTheDocument();
      expect(screen.queryByTestId('row-overdue-date-t-yest')).not.toBeInTheDocument();

      // Switch live to subline mode -> neutral checkbox, no trailing age, standalone line 2 subline when unparented
      overdueStyle.setStyle('subline');
      await tick();
      expect(yestRow).toHaveAttribute('data-overdue-style', 'subline');
      expect(yestChk).not.toHaveClass('is-overdue-amber');
      expect(yestChk).not.toHaveAttribute('data-overdue-tone');
      expect(screen.queryByTestId('row-overdue-age-t-yest')).not.toBeInTheDocument();
      expect(screen.queryByTestId('row-overdue-date-t-yest')).not.toBeInTheDocument();
      const yestSubline = screen.getByTestId('row-overdue-subline-t-yest');
      expect(yestSubline).toHaveTextContent('Yesterday');
      expect(yestSubline).toHaveAttribute('title', 'Scheduled for 2026-11-26');
      expect(yestSubline).toHaveAttribute('aria-label', 'Carried over from yesterday (2026-11-26)');
      expect(yestSubline.querySelector('.te-overdue-dot')).not.toBeNull();

      // Switch live to section mode -> neutral checkbox, no age/subline, quiet right-aligned muted date label
      overdueStyle.setStyle('section');
      await tick();
      expect(yestRow).toHaveAttribute('data-overdue-style', 'section');
      expect(yestChk).not.toHaveClass('is-overdue-amber');
      expect(yestChk).not.toHaveClass('is-overdue-deadline');
      expect(yestChk).not.toHaveAttribute('data-overdue-tone');
      expect(screen.queryByTestId('row-overdue-age-t-yest')).not.toBeInTheDocument();
      expect(screen.queryByTestId('row-overdue-subline-t-yest')).not.toBeInTheDocument();
      const yestDate = screen.getByTestId('row-overdue-date-t-yest');
      expect(yestDate).toHaveTextContent('Yesterday');
      expect(yestDate).toHaveAttribute('title', 'Scheduled for 2026-11-26');
      expect(yestDate).toHaveAttribute('aria-label', 'Carried over from yesterday (2026-11-26)');
      yestView.unmount();

      // 2. Both past start date and past deadline:
      // checkbox mode -> red checkbox (deadline priority) + compact amber age + distinct red deadline flag
      // subline mode -> neutral checkbox + subline dot beside project breadcrumb + distinct red deadline flag on right
      // section mode -> red checkbox (reserved for missed deadlines) + muted short date + distinct red deadline flag
      overdueStyle.setStyle('checkbox');
      const project: Project = {
        id: 'p-tax',
        title: 'MOE',
        notes: '',
        area_id: null,
        planning: 'active',
        evening_intent: false,
        deadline: null,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        created_by: 'u1',
        updated_by: 'u1',
        tag_ids: [],
        created_at: 1,
        updated_at: 1,
      };
      const bothTask = makeTask({
        id: 't-both',
        title: 'Submit tax filing',
        parent: { project: { project_id: 'p-tax', heading_id: null } },
        deadline: '2026-11-25',
      });
      const bothView = render(TaskRowSlotHarness, {
        props: {
          context: {
            task: bothTask,
            plan: makePlan({ task_id: 't-both', planning: { scheduled: '2026-11-22' } }),
            project,
            tags: [],
            isEvening: false,
            isOverdue: true,
            isToday: true,
            showProjectBadge: true,
          },
          projects: [project],
          todayIso: TODAY,
          checklistItems: [],
        },
      });
      const bothChk = screen.getByTestId('engine-task-row').querySelector('button.chk')!;
      expect(bothChk).toHaveClass('is-overdue-deadline');
      expect(bothChk).not.toHaveClass('is-overdue-amber');
      expect(bothChk).toHaveAttribute('data-overdue-tone', 'deadline');
      expect(screen.getByTestId('row-overdue-age-t-both')).toHaveTextContent('5d');
      const dlFlag = screen.getByTestId('row-deadline-t-both');
      expect(dlFlag).toHaveClass('is-overdue');
      expect(dlFlag).toHaveTextContent('2d overdue');

      overdueStyle.setStyle('subline');
      await tick();
      expect(bothChk).not.toHaveClass('is-overdue-deadline');
      expect(bothChk).not.toHaveClass('is-overdue-amber');
      expect(screen.queryByTestId('row-overdue-age-t-both')).not.toBeInTheDocument();
      expect(screen.getByTestId('row-breadcrumb-t-both')).toHaveTextContent('MOE');
      expect(screen.getByTestId('row-overdue-subline-t-both')).toHaveTextContent('5d ago');
      expect(screen.getByTestId('row-deadline-t-both')).toHaveClass('is-overdue');

      overdueStyle.setStyle('section');
      await tick();
      expect(bothChk).toHaveClass('is-overdue-deadline');
      expect(bothChk).not.toHaveClass('is-overdue-amber');
      expect(bothChk).toHaveAttribute('data-overdue-tone', 'deadline');
      expect(screen.queryByTestId('row-overdue-age-t-both')).not.toBeInTheDocument();
      expect(screen.queryByTestId('row-overdue-subline-t-both')).not.toBeInTheDocument();
      const bothDate = screen.getByTestId('row-overdue-date-t-both');
      expect(bothDate).toHaveAttribute('title', 'Scheduled for 2026-11-22');
      expect(bothDate.textContent?.trim()).toMatch(/22/);
      expect(screen.getByTestId('row-deadline-t-both')).toHaveClass('is-overdue');
      bothView.unmount();

      // 3. Scheduled today -> neutral checkbox, no age, subline, or section date cue
      overdueStyle.setStyle('checkbox');
      const todayTask = makeTask({ id: 't-today', title: 'Ship patch' });
      const todayView = render(TaskRowSlotHarness, {
        props: {
          context: {
            task: todayTask,
            plan: makePlan({ task_id: 't-today', planning: { scheduled: TODAY } }),
            tags: [],
            isEvening: false,
            isOverdue: false,
            isToday: true,
          },
          todayIso: TODAY,
          checklistItems: [],
        },
      });
      const todayRow = screen.getByTestId('engine-task-row');
      expect(todayRow).not.toHaveClass('is-overdue');
      expect(todayRow.querySelector('button.chk')).not.toHaveAttribute('data-overdue-tone');
      expect(screen.queryByTestId('row-overdue-age-t-today')).not.toBeInTheDocument();
      expect(screen.queryByTestId('row-overdue-subline-t-today')).not.toBeInTheDocument();
      expect(screen.queryByTestId('row-overdue-date-t-today')).not.toBeInTheDocument();
      todayView.unmount();

      // 4. Completed, canceled, logged, and trashed tasks NEVER render overdue cues in any mode
      for (const mode of ['checkbox', 'subline', 'section'] as const) {
        overdueStyle.setStyle(mode);
        for (const [idx, task] of [
          makeTask({ id: 't-sup-1', deadline: '2026-11-24', lifecycle: { status: 'completed', at: 100 } }),
          makeTask({ id: 't-sup-2', deadline: '2026-11-24', lifecycle: { status: 'canceled', at: 100 } }),
          makeTask({ id: 't-sup-3', deadline: '2026-11-24', logged_at: 100 }),
          makeTask({ id: 't-sup-4', deadline: '2026-11-24', trashed_at: 100 }),
        ].entries()) {
          const view = render(TaskRowSlotHarness, {
            props: {
              context: {
                task,
                plan: makePlan({ task_id: task.id, planning: { scheduled: '2026-11-20' } }),
                tags: [],
                isEvening: false,
                isOverdue: true,
                isToday: true,
              },
              todayIso: TODAY,
              checklistItems: [],
            },
          });
          const rowEl = screen.getByTestId('engine-task-row');
          const chk = rowEl.querySelector('button.chk')!;
          expect(rowEl, `suppressed case ${idx} (${mode})`).not.toHaveClass('is-overdue');
          expect(rowEl, `suppressed case ${idx} (${mode})`).not.toHaveAttribute('data-overdue');
          expect(chk, `suppressed chk ${idx} (${mode})`).not.toHaveClass('is-overdue-amber');
          expect(chk, `suppressed chk ${idx} (${mode})`).not.toHaveClass('is-overdue-deadline');
          expect(screen.queryByTestId(`row-overdue-age-${task.id}`)).not.toBeInTheDocument();
          expect(screen.queryByTestId(`row-overdue-subline-${task.id}`)).not.toBeInTheDocument();
          expect(screen.queryByTestId(`row-overdue-date-${task.id}`)).not.toBeInTheDocument();
          expect(screen.queryByTestId(`row-deadline-${task.id}`)).not.toBeInTheDocument();
          view.unmount();
        }
      }
    } finally {
      overdueStyle.setStyle('checkbox');
    }
  });
});

describe('TaskEditorCard & 6 Floating Pickers', () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.useRealTimers();
    viewport.setForTest(1360);
  });

  function renderEditor(overrides: {
    task?: Task;
    plan?: UserTaskPlan;
    repeatTemplate?: RepeatTemplateEntity;
    debounceMs?: number;
    readOnly?: boolean;
    draftScope?: string;
    editingNotice?: string | null;
    onBeginEditing?: (taskId: string, field?: string) => void;
    onEndEditing?: (taskId: string) => void;
    notesSlot?: Snippet<[NotesSlotProps]>;
    checklistSlot?: Snippet<[ChecklistSlotProps]>;
    onSaveContent?: (
      taskId: string,
      patch: { title?: string; notes?: string },
      originScope?: string,
    ) => boolean | void | Promise<boolean | void>;
    onDuplicate?: (taskId: string) => void | Promise<void>;
  } = {}) {
    const task = overrides.task ?? makeTask();
    const callbacks = {
      onSaveContent: overrides.onSaveContent ?? vi.fn(),
      onBeginEditing: overrides.onBeginEditing ?? vi.fn(),
      onEndEditing: overrides.onEndEditing ?? vi.fn(),
      onToggleComplete: vi.fn(),
      onSelectWhen: vi.fn(),
      onClearWhen: vi.fn(),
      onSelectDeadline: vi.fn(),
      onMoveTask: vi.fn(),
      onCreateProjectAndMove: vi.fn(),
      onToggleTag: vi.fn(),
      onCreateAndAttachTag: vi.fn(),
      onCreateAndAttachTags: vi.fn(),
      onSetEffort: vi.fn(),
      onSetReminder: vi.fn(),
      onSaveRepeat: vi.fn(),
      onPauseRepeat: vi.fn(),
      onStopRepeat: vi.fn(),
      onDuplicate: overrides.onDuplicate ?? vi.fn(),
      onConvertToProject: vi.fn(),
      onToggleCancel: vi.fn(),
      onTrash: vi.fn(),
      onUndo: vi.fn(),
      onClose: vi.fn(),
    };

    const view = render(TaskEditorCard, {
      props: {
        task,
        plan: overrides.plan ?? makePlan({ task_id: task.id }),
        todayIso: TODAY,
        allTags: SAMPLE_TAGS,
        projects: SAMPLE_PROJECTS,
        areas: SAMPLE_AREAS,
        headings: SAMPLE_HEADINGS,
        repeatTemplate: overrides.repeatTemplate,
        debounceMs: overrides.debounceMs ?? 250,
        readOnly: overrides.readOnly ?? false,
        ...(overrides.draftScope !== undefined ? { draftScope: overrides.draftScope } : {}),
        ...(overrides.editingNotice !== undefined
          ? { editingNotice: overrides.editingNotice }
          : {}),
        ...(overrides.notesSlot !== undefined ? { notesSlot: overrides.notesSlot } : {}),
        ...(overrides.checklistSlot !== undefined
          ? { checklistSlot: overrides.checklistSlot }
          : {}),
        ...callbacks,
      },
    });

    return { view, task, callbacks };
  }

  it('has ZERO Done or Discard buttons, never saves mid-typing, and commits partial patch on blur', async () => {
    vi.useFakeTimers();
    const { callbacks } = renderEditor();

    expect(screen.queryByRole('button', { name: /^done$/i })).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^discard$/i })).not.toBeInTheDocument();

    const titleInput = screen.getByTestId('task-editor-title');
    await fireEvent.input(titleInput, { target: { value: 'Updated title\n quietly' } });
    expect(titleInput).toHaveValue('Updated title quietly');
    expect(titleInput.parentElement?.querySelector('.task-title-mirror')).toHaveTextContent(
      'Updated title quietly',
    );
    expect(callbacks.onSaveContent).not.toHaveBeenCalled();

    // Advancing timers must NOT trigger mid-typing saves; draft is stored locally only
    vi.advanceTimersByTime(5000);
    expect(callbacks.onSaveContent).not.toHaveBeenCalled();
    expect(loadFieldDraft(makeDraftKey('task', 't-1', 'title'), 'Draft architecture spec')).toBe(
      'Updated title quietly',
    );

    // Commits partial { title } patch on blur and clears local draft
    await fireEvent.blur(titleInput);
    expect(callbacks.onSaveContent).toHaveBeenCalledTimes(1);
    expect(callbacks.onSaveContent).toHaveBeenCalledWith('t-1', {
      title: 'Updated title quietly',
    });
    expect(loadFieldDraft(makeDraftKey('task', 't-1', 'title'), 'Draft architecture spec')).toBeNull();
  });

  it.each([
    { line: 'single line', wrapAt: Infinity, caret: 2, movesToNotes: true },
    { line: 'earlier visual line', wrapAt: 10, caret: 2, movesToNotes: false },
    { line: 'last visual line', wrapAt: 10, caret: 15, movesToNotes: true },
  ])('handles ArrowDown on the $line of the title', async ({ wrapAt, caret, movesToNotes }) => {
    renderEditor();
    const title = screen.getByTestId<HTMLTextAreaElement>('task-editor-title');
    const notes = screen.getByTestId('task-editor-notes');
    const range = document.createRange();
    // jsdom does not lay out soft-wrapped text; supply the mirror's visual line positions.
    Object.defineProperty(range, 'getBoundingClientRect', {
      value: () => new DOMRect(0, range.startOffset < wrapAt ? 0 : 20, 0, 20),
    });
    vi.spyOn(document, 'createRange').mockReturnValue(range);

    title.focus();
    title.setSelectionRange(caret, caret);
    const arrowDown = new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true });
    await fireEvent(title, arrowDown);

    expect(arrowDown.defaultPrevented).toBe(movesToNotes);
    expect(movesToNotes ? notes : title).toHaveFocus();
  });

  it('flushes immediately on outside click (not pointerdown) and on Esc', async () => {
    vi.useFakeTimers();
    const { callbacks } = renderEditor();

    const titleInput = screen.getByTestId('task-editor-title');
    await fireEvent.input(titleInput, { target: { value: 'Flushed on outside click' } });
    expect(callbacks.onSaveContent).not.toHaveBeenCalled();

    // Pointerdown outside must NOT collapse the card early (prevents shifting rows below before mouseup/click)
    await fireEvent.pointerDown(document.body);
    expect(callbacks.onClose).not.toHaveBeenCalled();

    await fireEvent.pointerUp(document.body);
    await fireEvent.click(document.body);
    expect(callbacks.onSaveContent).toHaveBeenCalledWith('t-1', {
      title: 'Flushed on outside click',
    });
    expect(callbacks.onClose).toHaveBeenCalledTimes(1);
  });

  it('closes expanded TaskEditorCard and completes sibling task in one click', async () => {
    vi.useFakeTimers();
    const { callbacks } = renderEditor();

    const siblingTask = makeTask({ id: 't-2', title: 'Sibling task below editor' });
    const siblingCtx: TaskRowContext = {
      task: siblingTask,
      plan: makePlan({ task_id: 't-2' }),
      tags: [],
      isToday: true,
      isEvening: false,
      isOverdue: false,
      showStartPrefix: false,
      showProjectBadge: false,
      showTodayStar: false,
      showStopDate: false,
    };
    const onSiblingToggle = vi.fn();
    render(TaskRowSlotHarness, {
      props: {
        context: siblingCtx,
        todayIso: TODAY,
        checklistItems: [],
        onToggleComplete: onSiblingToggle,
      },
    });

    const titleInput = screen.getByTestId('task-editor-title');
    await fireEvent.input(titleInput, { target: { value: 'Edited before sibling check' } });

    const siblingRow = document.querySelector<HTMLElement>('[data-task-id="t-2"]')!;
    const siblingChk = siblingRow.querySelector<HTMLButtonElement>('button.chk.te-chk')!;

    // Pointerdown on sibling checkbox must NOT close/collapse the open card before mouseup/click lands
    await fireEvent.pointerDown(siblingChk);
    expect(callbacks.onClose).not.toHaveBeenCalled();

    // Mouseup + click completes the sibling task AND flushes/closes the expanded card in one click
    await fireEvent.pointerUp(siblingChk);
    await fireEvent.click(siblingChk);

    expect(onSiblingToggle).toHaveBeenCalledTimes(1);
    expect(onSiblingToggle).toHaveBeenCalledWith('t-2');
    expect(callbacks.onSaveContent).toHaveBeenCalledWith('t-1', {
      title: 'Edited before sibling check',
    });
    expect(callbacks.onClose).toHaveBeenCalledTimes(1);
  });

  it('does not close TaskEditorCard when pointerdown starts inside card and releases outside', async () => {
    const { callbacks } = renderEditor();
    const titleInput = screen.getByTestId('task-editor-title');

    await fireEvent.pointerDown(titleInput);
    await fireEvent.pointerUp(document.body);
    await fireEvent.click(document.body);
    expect(callbacks.onClose).not.toHaveBeenCalled();

    // A subsequent genuine outside click still closes the card once
    await fireEvent.pointerDown(document.body);
    await fireEvent.pointerUp(document.body);
    await fireEvent.click(document.body);
    expect(callbacks.onClose).toHaveBeenCalledTimes(1);
  });

  it('locks card rendered height strictly (no shrink or grow) on outside pointerdown through notes blur and restores prior styles', async () => {
    const { view, callbacks } = renderEditor({
      task: makeTask({ notes: '- Item 1\n- Item 2\n- Item 3\n- Item 4' }),
    });
    const card = view.container.querySelector<HTMLElement>('[data-testid="task-editor-card"]')!;
    const notesTextarea = screen.getByTestId('task-editor-notes') as HTMLTextAreaElement;

    // Seed prior inline styles to verify clean restoration on release
    card.style.overflow = 'visible';

    vi.spyOn(card, 'getBoundingClientRect').mockReturnValue({
      x: 0,
      y: 0,
      top: 0,
      left: 0,
      right: 400,
      bottom: 240,
      width: 400,
      height: 240,
      toJSON: () => ({}),
    });

    notesTextarea.focus();
    await fireEvent.pointerDown(document.body);
    // Simulate blur shrinking or growing a multiline notes widget between mousedown and mouseup
    await fireEvent.blur(notesTextarea);

    expect(card.style.height).toBe('240px');
    expect(card.style.minHeight).toBe('240px');
    expect(card.style.maxHeight).toBe('240px');
    expect(card.style.overflow).toBe('hidden');
    expect(callbacks.onClose).not.toHaveBeenCalled();

    // If gesture cancels instead of clicking, height lock releases and restores prior inline styles
    await fireEvent.pointerCancel(document.body);
    expect(card.style.height).toBe('');
    expect(card.style.minHeight).toBe('');
    expect(card.style.maxHeight).toBe('');
    expect(card.style.overflow).toBe('visible');
    expect(callbacks.onClose).not.toHaveBeenCalled();

    // Full outside click keeps card height strictly locked through blur until click triggers close
    await fireEvent.pointerDown(document.body);
    await fireEvent.blur(notesTextarea);
    expect(card.style.height).toBe('240px');
    expect(card.style.minHeight).toBe('240px');
    expect(card.style.maxHeight).toBe('240px');
    expect(card.style.overflow).toBe('hidden');

    await fireEvent.pointerUp(document.body);
    await fireEvent.click(document.body);
    expect(callbacks.onClose).toHaveBeenCalledTimes(1);
  });

  it('keeps checkbox button hit target non-shrinking and animates only inner .chk-box', () => {
    const { view: cardView } = renderEditor();
    const cardChk = cardView.container.querySelector<HTMLButtonElement>('button.chk.te-card-chk')!;
    expect(cardChk.querySelector('.chk-box')).not.toBeNull();

    const rowCtx: TaskRowContext = {
      task: makeTask({ id: 't-chk-row', title: 'Row checkbox' }),
      plan: makePlan({ task_id: 't-chk-row' }),
      tags: [],
      isToday: true,
      isEvening: false,
      isOverdue: false,
      showStartPrefix: false,
      showProjectBadge: false,
      showTodayStar: false,
      showStopDate: false,
    };
    const { container: editorRowContainer } = render(TaskRowSlotHarness, {
      props: { context: rowCtx, todayIso: TODAY, checklistItems: [] },
    });
    const rowChk = editorRowContainer.querySelector<HTMLButtonElement>('button.chk.te-chk')!;
    expect(rowChk.querySelector('.chk-box')).not.toBeNull();

    const { container: viewsRowContainer } = render(ViewsTaskRow, {
      props: { context: rowCtx },
    });
    const viewsChk = viewsRowContainer.querySelector<HTMLButtonElement>('button.chk')!;
    expect(viewsChk.querySelector('.chk-box')).not.toBeNull();

    const nodeProcess = (
      globalThis as {
        process?: {
          cwd(): string;
          getBuiltinModule?(id: string): { readFileSync(path: string, enc: string): string };
        };
      }
    ).process;
    const baseCss = nodeProcess
      ?.getBuiltinModule?.('node:fs')
      .readFileSync(`${nodeProcess.cwd()}/src/styles/base.css`, 'utf8');
    expect(baseCss).toBeTruthy();

    // Never scale the <button> hit target itself on :active; scale only inner .chk-box
    expect(baseCss).not.toMatch(/\.chk:active(?::not\(:disabled\))?\s*\{[^}]*transform\s*:/);
    expect(baseCss).toMatch(/\.chk:active:not\(:disabled\)\s+\.chk-box\s*\{[^}]*transform:\s*scale\(/);
    expect(baseCss).toMatch(/\.chk::after\s*\{[^}]*inset:\s*-4px;/);
    // Keep generic button hover specificity below .btn-primary:hover:not(:disabled) via :where()
    expect(baseCss).toContain('button:hover:not(:disabled):where(:not(.chk))');
    expect(baseCss).not.toContain('button:hover:not(:disabled):not(.chk)');
    expect(taskRowSource).not.toMatch(/\.te-chk:active(?::not\(:disabled\))?\s*\{[^}]*transform\s*:/);
    expect(taskEditorCardSource).not.toMatch(
      /\.te-card-chk:active(?::not\(:disabled\))?\s*\{[^}]*transform\s*:/,
    );
  });

  it('flushes immediately on Esc when no floating picker is open', async () => {
    vi.useFakeTimers();
    const { callbacks } = renderEditor();

    const titleInput = screen.getByTestId('task-editor-title');
    await fireEvent.input(titleInput, { target: { value: 'Flushed on Escape' } });
    await fireEvent.keyDown(titleInput, { key: 'Escape' });

    expect(callbacks.onSaveContent).toHaveBeenCalledWith('t-1', {
      title: 'Flushed on Escape',
    });
    expect(callbacks.onClose).toHaveBeenCalledTimes(1);
  });

  it('keeps card open on Esc when a floating picker is open and closes card on second Esc', async () => {
    const { callbacks } = renderEditor();

    await fireEvent.click(screen.getByTestId('pill-when'));
    expect(screen.getByTestId('picker-when')).toBeInTheDocument();

    await fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByTestId('picker-when')).not.toBeInTheDocument();
    expect(callbacks.onClose).not.toHaveBeenCalled();

    const titleInput = screen.getByTestId('task-editor-title');
    await fireEvent.keyDown(titleInput, { key: 'Escape' });
    expect(callbacks.onClose).toHaveBeenCalledTimes(1);
  });

  it('absorbs #tag and ~15m live while keeping URLs with #anchor intact and batching multiple tags', async () => {
    const { callbacks } = renderEditor();
    const titleInput = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;

    await fireEvent.input(titleInput, {
      target: { value: 'Read https://example.com/a#b #focus #urgent ~15m ' },
    });

    expect(titleInput.value.trim()).toBe('Read https://example.com/a#b');
    expect(callbacks.onCreateAndAttachTags).toHaveBeenCalledTimes(1);
    expect(callbacks.onCreateAndAttachTags).toHaveBeenCalledWith('t-1', ['focus', 'urgent']);
    expect(callbacks.onSetEffort).toHaveBeenCalledWith('t-1', 15);
  });

  it('removes a pasted tag before an unchanged title and lets ArrowDown focus Notes', async () => {
    const { task, callbacks } = renderEditor({ task: makeTask({ title: 'Plan' }) });
    const title = screen.getByTestId<HTMLTextAreaElement>('task-editor-title');

    title.focus();
    title.value = '#focus Plan';
    title.setSelectionRange(7, 7);
    await fireEvent.input(title, { inputType: 'insertFromPaste' });
    await fireEvent.keyDown(title, { key: 'ArrowDown' });

    expect(title).toHaveValue('Plan');
    expect(callbacks.onCreateAndAttachTags).toHaveBeenCalledWith(task.id, ['focus']);
    expect(screen.getByTestId('task-editor-notes')).toHaveFocus();
  });

  it.each([
    { value: 'Longer title', caret: 7 },
    { value: 'Plot', caret: 2 },
  ])('leaves ArrowDown to the browser when the title mirror is stale ($value)', async ({ value, caret }) => {
    renderEditor({ task: makeTask({ title: 'Plan' }) });
    const title = screen.getByTestId<HTMLTextAreaElement>('task-editor-title');
    title.focus();
    title.value = value;
    title.setSelectionRange(caret, caret);
    const createRange = vi.spyOn(document, 'createRange');

    const arrowDown = new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true });
    await fireEvent(title, arrowDown);

    expect(createRange).not.toHaveBeenCalled();
    expect(arrowDown.defaultPrevented).toBe(false);
    expect(title).toHaveFocus();
  });

  it('dismisses only the open floating picker or overflow menu on first outside click without closing card', async () => {
    const { callbacks } = renderEditor();

    // 1. Open WhenPicker, then click outside -> closes picker ONLY, card stays open
    await fireEvent.click(screen.getByTestId('pill-when'));
    expect(screen.getByTestId('picker-when')).toBeInTheDocument();

    await fireEvent.pointerDown(document.body);
    await fireEvent.pointerUp(document.body);
    await fireEvent.click(document.body);
    expect(screen.queryByTestId('picker-when')).not.toBeInTheDocument();
    expect(callbacks.onClose).not.toHaveBeenCalled();

    // Wait for microtask that clears suppressOutsideClose
    await Promise.resolve();

    // 2. Open overflow menu, then click outside -> closes menu ONLY, card stays open
    await fireEvent.click(screen.getByTestId('editor-more-btn'));
    expect(screen.getByTestId('editor-overflow-menu')).toBeInTheDocument();

    await fireEvent.pointerDown(document.body);
    await fireEvent.pointerUp(document.body);
    await fireEvent.click(document.body);
    expect(screen.queryByTestId('editor-overflow-menu')).not.toBeInTheDocument();
    expect(callbacks.onClose).not.toHaveBeenCalled();

    await Promise.resolve();

    // 3. Subsequent outside click with no surface open closes the card
    await fireEvent.pointerDown(document.body);
    await fireEvent.pointerUp(document.body);
    await fireEvent.click(document.body);
    expect(callbacks.onClose).toHaveBeenCalledTimes(1);
  });

  it('keeps clearing When and clearing Deadline strictly independent', async () => {
    const task = makeTask({ deadline: '2026-12-05' });
    const { callbacks } = renderEditor({ task });

    // Today pill is active blue
    expect(screen.getByTestId('pill-when')).toHaveClass('is-today-blue');

    // Open WhenPicker and click Clear -> calls onClearWhen, NEVER onSelectDeadline
    await fireEvent.click(screen.getByTestId('pill-when'));
    expect(screen.getByTestId('picker-when')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('when-clear-btn'));
    expect(callbacks.onClearWhen).toHaveBeenCalledWith('t-1');
    expect(callbacks.onSelectDeadline).not.toHaveBeenCalled();

    // Open DeadlinePicker and click Clear -> calls onSelectDeadline(null), NEVER onSelectWhen/onClearWhen again
    await fireEvent.click(screen.getByTestId('pill-deadline'));
    expect(screen.getByTestId('picker-deadline')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('deadline-clear-btn'));
    expect(callbacks.onSelectDeadline).toHaveBeenCalledWith('t-1', null);
    expect(callbacks.onSelectWhen).not.toHaveBeenCalled();
    expect(callbacks.onClearWhen).toHaveBeenCalledTimes(1);
  });

  it('applies .pill-move-cap truncation and supports MovePicker heading search + create-on-move', async () => {
    const task = makeTask({
      parent: { project: { project_id: 'p-launch', heading_id: 'h-qa' } },
    });
    const { callbacks } = renderEditor({ task });

    const movePill = screen.getByTestId('pill-move');
    expect(movePill).toHaveClass('pill-move-cap');
    expect(movePill).toHaveTextContent('OpenDing Desktop Launch Milestone v1 › QA & Verification');

    await fireEvent.click(movePill);
    const search = screen.getByTestId('move-search-input');
    await fireEvent.input(search, { target: { value: 'QA' } });
    const headingOpt = screen.getByTestId('move-opt-heading-h-qa');
    expect(headingOpt).toBeInTheDocument();
    await fireEvent.click(headingOpt);
    expect(callbacks.onMoveTask).toHaveBeenCalledWith(
      't-1',
      { project: { project_id: 'p-launch', heading_id: 'h-qa' } },
      'processed',
    );

    // Re-open and type non-existent project name -> + Create project "..." & Move
    await fireEvent.click(movePill);
    const searchAgain = screen.getByTestId('move-search-input');
    await fireEvent.input(searchAgain, { target: { value: 'Brand New Roadmap' } });
    const createBtn = screen.getByTestId('move-create-project');
    expect(createBtn).toHaveTextContent('Create project “Brand New Roadmap” & Move');
    await fireEvent.click(createBtn);
    expect(callbacks.onCreateProjectAndMove).toHaveBeenCalledWith('t-1', 'Brand New Roadmap');
  });

  it('supports TagPicker create, EffortPicker 6-stop + stepper, RepeatReminderPicker, and overflow menu', async () => {
    const repeatTemplate: RepeatTemplateEntity = {
      id: 'rt-1',
      title: 'Draft architecture spec',
      target_kind: 'task',
      cadence: { unit: 'weekly', interval: 1, weekdays: ['fri'] },
      mode: 'after_completion',
      paused: false,
      stopped_at: null,
      parent: null,
    };
    const { callbacks } = renderEditor({ repeatTemplate });

    // TagPicker create
    await fireEvent.click(screen.getByTestId('ghost-btn-tags'));
    const tagSearch = screen.getByTestId('tag-picker-search');
    await fireEvent.input(tagSearch, { target: { value: 'sprints' } });
    await fireEvent.click(screen.getByTestId('tag-picker-create'));
    expect(callbacks.onCreateAndAttachTag).toHaveBeenCalledWith('t-1', 'sprints');

    // EffortPicker 6-stop + stepper
    await fireEvent.click(screen.getByTestId('ghost-btn-effort'));
    await fireEvent.click(screen.getByTestId('effort-stop-30'));
    expect(callbacks.onSetEffort).toHaveBeenCalledWith('t-1', 30);
    await fireEvent.click(screen.getByTestId('effort-plus-5'));
    expect(callbacks.onSetEffort).toHaveBeenCalledWith('t-1', 5);

    // RepeatReminderPicker pause + stop
    await fireEvent.click(screen.getByTestId('ed-active-repeat'));
    await fireEvent.click(screen.getByTestId('repeat-pause-btn'));
    expect(callbacks.onPauseRepeat).toHaveBeenCalledWith('t-1', true);
    await fireEvent.click(screen.getByTestId('repeat-stop-btn'));
    expect(callbacks.onStopRepeat).toHaveBeenCalledWith('t-1');

    // Overflow ••• menu
    await fireEvent.click(screen.getByTestId('editor-more-btn'));
    expect(screen.getByTestId('overflow-duplicate')).toBeInTheDocument();
    expect(screen.getByTestId('overflow-convert-project')).toBeInTheDocument();
    expect(screen.getByTestId('overflow-mark-canceled')).toBeInTheDocument();
    expect(screen.getByTestId('overflow-move-trash')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('overflow-duplicate'));
    expect(callbacks.onDuplicate).toHaveBeenCalledWith('t-1');
  });

  it.each([
    {
      trigger: 'repeat',
      surfaceId: 'picker-repeat-reminder',
      select: () =>
        fireEvent.change(screen.getByTestId('repeat-cadence-select'), { target: { value: 'weekly' } }),
      update: {
        repeatTemplate: {
          id: 'rt-1',
          title: 'Draft architecture spec',
          target_kind: 'task',
          cadence: { unit: 'weekly', interval: 1, weekdays: ['fri'] },
          mode: 'after_completion',
          paused: false,
          stopped_at: null,
          parent: null,
        } satisfies RepeatTemplateEntity,
      },
    },
    {
      trigger: 'effort',
      surfaceId: 'picker-effort',
      select: () => fireEvent.click(screen.getByTestId('effort-stop-30')),
      update: { task: makeTask({ effort_minutes: 30 }) },
    },
  ])('keeps the $trigger picker at its opening position until reopened', async ({
    trigger,
    surfaceId,
    select,
    update,
  }) => {
    viewport.setForTest(1360);
    const ghostId = `ghost-btn-${trigger}`;
    const chipId = `ed-active-${trigger}`;
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.dataset.testid === ghostId) return new DOMRect(650, 160, 28, 27);
      if (this.dataset.testid === chipId) return new DOMRect(210, 160, 80, 27);
      return new DOMRect();
    });
    const { view, callbacks } = renderEditor();

    await fireEvent.click(screen.getByTestId(ghostId));
    const surface = screen.getByTestId(surfaceId);
    expect(surface).toHaveStyle({ left: '438px', top: '193px' });

    await select();
    await view.rerender(update);
    expect(screen.queryByTestId(ghostId)).not.toBeInTheDocument();
    const chip = screen.getByTestId(chipId);
    expect(surface).toHaveStyle({ left: '438px', top: '193px' });

    await fireEvent.pointerDown(chip);
    expect(surface).toBeInTheDocument();
    await fireEvent.pointerDown(document.body);
    expect(surface).not.toBeInTheDocument();
    expect(callbacks.onClose).not.toHaveBeenCalled();

    await fireEvent.click(chip);
    expect(screen.getByTestId(surfaceId)).toHaveStyle({ left: '50px', top: '193px' });
  });

  it('supports mouse-free keyboard shortcuts for pickers, scheduling, and redesigned repeat picker', async () => {
    const callbacks = {
      onSaveContent: vi.fn(),
      onToggleComplete: vi.fn(),
      onSelectWhen: vi.fn(),
      onClearWhen: vi.fn(),
      onSelectDeadline: vi.fn(),
      onMoveTask: vi.fn(),
      onCreateProjectAndMove: vi.fn(),
      onToggleTag: vi.fn(),
      onCreateAndAttachTag: vi.fn(),
      onSetEffort: vi.fn(),
      onSetReminder: vi.fn(),
      onSaveRepeat: vi.fn(),
      onDuplicate: vi.fn(),
      onConvertToProject: vi.fn(),
      onToggleCancel: vi.fn(),
      onTrash: vi.fn(),
      onClose: vi.fn(),
    };

    render(TaskEditorCard, {
      props: {
        task: makeTask({ id: 't-kbd', title: 'Keyboard driven task' }),
        todayIso: TODAY,
        allTags: SAMPLE_TAGS,
        projects: SAMPLE_PROJECTS,
        areas: SAMPLE_AREAS,
        headings: SAMPLE_HEADINGS,
        ...callbacks,
      },
    });

    const card = screen.getByTestId('task-editor-card');

    // Mod+T schedules Today, Mod+E schedules This Evening
    await fireEvent.keyDown(card, { key: 't', metaKey: true });
    expect(callbacks.onSelectWhen).toHaveBeenCalledWith('t-kbd', { scheduled: TODAY }, false);
    await fireEvent.keyDown(card, { key: 'e', metaKey: true });
    expect(callbacks.onSelectWhen).toHaveBeenCalledWith('t-kbd', { scheduled: TODAY }, true);

    // Mod+S opens When picker
    await fireEvent.keyDown(card, { key: 's', metaKey: true });
    expect(screen.getByTestId('picker-when')).toBeInTheDocument();

    // Shift+Mod+D switches to Deadline picker
    await fireEvent.keyDown(card, { key: 'D', metaKey: true, shiftKey: true });
    expect(screen.getByTestId('picker-deadline')).toBeInTheDocument();

    // Shift+Mod+M switches to Move picker
    await fireEvent.keyDown(card, { key: 'M', metaKey: true, shiftKey: true });
    expect(screen.getByTestId('picker-move')).toBeInTheDocument();

    // Shift+Mod+T switches to Tag picker
    await fireEvent.keyDown(card, { key: 'T', metaKey: true, shiftKey: true });
    expect(screen.getByTestId('picker-tags')).toBeInTheDocument();

    // Shift+Mod+E switches to Effort picker
    await fireEvent.keyDown(card, { key: 'E', metaKey: true, shiftKey: true });
    expect(screen.getByTestId('picker-effort')).toBeInTheDocument();

    // Shift+Mod+R opens redesigned Repeat & Reminder picker
    await fireEvent.keyDown(card, { key: 'R', metaKey: true, shiftKey: true });
    expect(screen.getByTestId('picker-repeat-reminder')).toBeInTheDocument();
    await fireEvent.change(screen.getByTestId('repeat-cadence-select'), {
      target: { value: 'weekly' },
    });
    expect(callbacks.onSaveRepeat).toHaveBeenCalledWith('t-kbd', {
      cadence: 'weekly',
      interval: 1,
      mode: 'after_completion',
    });

    // Segmented mode button appears once cadence != none
    await fireEvent.click(screen.getByTestId('repeat-mode-fixed-schedule'));
    expect(callbacks.onSaveRepeat).toHaveBeenCalledWith('t-kbd', {
      cadence: 'weekly',
      interval: 1,
      mode: 'fixed_schedule',
    });

    // Mod+K toggles completion
    await fireEvent.keyDown(card, { key: 'k', metaKey: true });
    expect(callbacks.onToggleComplete).toHaveBeenCalledWith('t-kbd');
  });

  it('commits partial patches on field switch, restores crash-recovery drafts, and flushes on visibilitychange & pagehide', async () => {
    const taskId = 't-draft-1';
    saveFieldDraft(makeDraftKey('task', taskId, 'notes'), 'Recovered notes draft', 'Persisted notes');

    const { callbacks } = renderEditor({
      task: makeTask({ id: taskId, title: 'Original title', notes: 'Persisted notes' }),
    });

    const titleInput = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    const notesInput = screen.getByTestId('task-editor-notes') as HTMLTextAreaElement;
    expect(notesInput.value).toBe('Recovered notes draft');

    // Type in title then switch focus to notes -> flushes partial { title } only
    await fireEvent.focus(titleInput);
    await fireEvent.input(titleInput, { target: { value: 'Title on switch' } });
    await fireEvent.focus(notesInput);
    expect(callbacks.onSaveContent).toHaveBeenCalledWith(taskId, { title: 'Title on switch' });

    // Trigger visibilitychange hidden -> flushes dirty recovered notes only
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    await vi.waitFor(() => {
      expect(callbacks.onSaveContent).toHaveBeenCalledWith(taskId, {
        notes: 'Recovered notes draft',
      });
    });
    expect(loadFieldDraft(makeDraftKey('task', taskId, 'notes'), 'Persisted notes')).toBeNull();

    // Type more notes and trigger pagehide -> flushes dirty notes
    await fireEvent.input(notesInput, { target: { value: 'Notes before pagehide' } });
    window.dispatchEvent(new Event('pagehide'));
    await vi.waitFor(() => {
      expect(callbacks.onSaveContent).toHaveBeenCalledWith(taskId, {
        notes: 'Notes before pagehide',
      });
    });

    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
    clearFieldDraft(makeDraftKey('task', taskId, 'title'));
    clearFieldDraft(makeDraftKey('task', taskId, 'notes'));
  });

  it('protects focused fields from remote sync overwrites and handles clean vs dirty blur and entity switch', async () => {
    const taskA = makeTask({ id: 't-sync-a', title: 'Alpha', notes: 'Alpha notes' });
    const { view, callbacks } = renderEditor({ task: taskA });

    const titleInput = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    const notesInput = screen.getByTestId('task-editor-notes') as HTMLTextAreaElement;

    // Focus title (clean), set caret, and receive remote sync for BOTH title and notes
    titleInput.focus();
    await fireEvent.focus(titleInput);
    titleInput.setSelectionRange(3, 3);

    await view.rerender({
      task: makeTask({ id: 't-sync-a', title: 'Alpha remote', notes: 'Remote notes' }),
    });

    // Focused title is protected (caret preserved); unfocused clean notes adopted remote update
    expect(titleInput.value).toBe('Alpha');
    expect(titleInput.selectionStart).toBe(3);
    expect(notesInput.value).toBe('Remote notes');

    // Clean blur on title adopts remote title without calling onSaveContent
    await fireEvent.blur(titleInput);
    expect(callbacks.onSaveContent).not.toHaveBeenCalled();
    expect(titleInput.value).toBe('Alpha remote');

    // Focus notes, edit locally (dirty), receive remote sync, then blur -> commits local edit
    await fireEvent.focus(notesInput);
    await fireEvent.input(notesInput, { target: { value: 'Local notes edit' } });
    await view.rerender({
      task: makeTask({ id: 't-sync-a', title: 'Alpha remote', notes: 'Concurrent remote notes' }),
    });
    expect(notesInput.value).toBe('Local notes edit');
    await fireEvent.blur(notesInput);
    expect(callbacks.onSaveContent).toHaveBeenCalledWith('t-sync-a', {
      notes: 'Local notes edit',
    });

    // Edit title on taskA and switch directly to taskB -> flushes taskA and loads taskB cleanly
    await fireEvent.focus(titleInput);
    await fireEvent.input(titleInput, { target: { value: 'Alpha before switch' } });
    saveFieldDraft(makeDraftKey('task', 't-sync-b', 'notes'), 'Recovered B notes', 'Persisted B');
    await view.rerender({
      task: makeTask({ id: 't-sync-b', title: 'Beta', notes: 'Persisted B' }),
    });

    expect(callbacks.onSaveContent).toHaveBeenCalledWith('t-sync-a', {
      title: 'Alpha before switch',
    });
    expect(titleInput.value).toBe('Beta');
    expect(notesInput.value).toBe('Recovered B notes');

    clearFieldDraft(makeDraftKey('task', 't-sync-a', 'title'));
    clearFieldDraft(makeDraftKey('task', 't-sync-a', 'notes'));
    clearFieldDraft(makeDraftKey('task', 't-sync-b', 'notes'));
  });

  it('preserves draft on failed save, awaits in-flight blur save before actions, handles A -> B -> A, preserves focus across switch, and resets on Viewer downgrade', async () => {
    // 1. Failed save (rejection and explicit false) preserves crash-recovery draft and allows retry
    const failTask = makeTask({ id: 't-fail-1', title: 'Alpha', notes: '' });
    let mode: 'reject' | 'false' | 'ok' = 'reject';
    const failSave = vi.fn(async () => {
      if (mode === 'reject') throw new Error('network error');
      if (mode === 'false') return false;
      return true;
    });
    const first = renderEditor({ task: failTask, onSaveContent: failSave });
    const failTitle = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    await fireEvent.focus(failTitle);
    await fireEvent.input(failTitle, { target: { value: 'Unsaved edit' } });
    await fireEvent.blur(failTitle);
    await vi.waitFor(() => expect(failSave).toHaveBeenCalledTimes(1));
    expect(loadFieldDraft(makeDraftKey('task', 't-fail-1', 'title'), 'Alpha')).toBe('Unsaved edit');

    mode = 'false';
    await fireEvent.focus(failTitle);
    await fireEvent.blur(failTitle);
    await vi.waitFor(() => expect(failSave).toHaveBeenCalledTimes(2));
    expect(loadFieldDraft(makeDraftKey('task', 't-fail-1', 'title'), 'Alpha')).toBe('Unsaved edit');

    mode = 'ok';
    await fireEvent.focus(failTitle);
    await fireEvent.blur(failTitle);
    await vi.waitFor(() =>
      expect(loadFieldDraft(makeDraftKey('task', 't-fail-1', 'title'), 'Alpha')).toBeNull(),
    );
    first.view.unmount();

    // 2. In-flight blur save is awaited before Duplicate executes, AND A -> B -> A commits both B and A
    const order: string[] = [];
    let resolveFirstSave!: () => void;
    let persistedTitle = 'A';
    let saveChain = Promise.resolve();
    const serializedSave = vi.fn((_id: string, patch: { title?: string }) => {
      const next = saveChain.then(async () => {
        if (patch.title === 'B') {
          await new Promise<void>((r) => {
            resolveFirstSave = r;
          });
        }
        if (patch.title !== undefined && patch.title !== persistedTitle) {
          persistedTitle = patch.title;
          order.push(`save:${patch.title}`);
        }
        return true;
      });
      saveChain = next.then(
        () => {},
        () => {},
      );
      return next;
    });
    const onDuplicate = vi.fn(() => {
      order.push(`duplicate:${persistedTitle}`);
    });
    const second = renderEditor({
      task: makeTask({ id: 't-flight', title: 'A', notes: '' }),
      onSaveContent: serializedSave,
      onDuplicate,
    });
    const titleEl = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    await fireEvent.focus(titleEl);
    await fireEvent.input(titleEl, { target: { value: 'B' } });
    const blurB = fireEvent.blur(titleEl);

    // Trigger Cmd+D Duplicate while blur save for B is STILL in flight
    await fireEvent.keyDown(screen.getByTestId('task-editor-card'), { key: 'd', metaKey: true });
    expect(onDuplicate).not.toHaveBeenCalled();

    resolveFirstSave();
    await blurB;
    await vi.waitFor(() => expect(onDuplicate).toHaveBeenCalledTimes(1));
    expect(order).toEqual(['save:B', 'duplicate:B']);

    // Now test A -> B -> A while B -> C is still in flight
    order.length = 0;
    let resolveCSave!: () => void;
    serializedSave.mockImplementation((_id: string, patch: { title?: string }) => {
      const next = saveChain.then(async () => {
        if (patch.title === 'C') {
          await new Promise<void>((r) => {
            resolveCSave = r;
          });
        }
        if (patch.title !== undefined && patch.title !== persistedTitle) {
          persistedTitle = patch.title;
          order.push(`save:${patch.title}`);
        }
        return true;
      });
      saveChain = next.then(
        () => {},
        () => {},
      );
      return next;
    });

    await fireEvent.focus(titleEl);
    await fireEvent.input(titleEl, { target: { value: 'C' } });
    const blurC = fireEvent.blur(titleEl);

    await fireEvent.focus(titleEl);
    await fireEvent.input(titleEl, { target: { value: 'B' } });
    const blurBackToB = fireEvent.blur(titleEl);

    resolveCSave();
    await blurC;
    await blurBackToB;
    expect(order).toEqual(['save:C', 'save:B']);
    expect(persistedTitle).toBe('B');

    // 3. Task switch while title textarea stays focused preserves focus protection on new task
    titleEl.focus();
    await second.view.rerender({
      task: makeTask({ id: 't-flight-2', title: 'New Task', notes: '' }),
    });
    expect(document.activeElement).toBe(titleEl);
    titleEl.setSelectionRange(3, 3);
    await second.view.rerender({
      task: makeTask({ id: 't-flight-2', title: 'Remote Overwrite', notes: '' }),
    });
    expect(titleEl.value).toBe('New Task');
    expect(titleEl.selectionStart).toBe(3);

    // 4. Same-task Viewer downgrade (readOnly: false -> true) resets dirty text to persisted value
    await fireEvent.input(titleEl, { target: { value: 'Dirty before viewer downgrade' } });
    await second.view.rerender({
      task: makeTask({ id: 't-flight-2', title: 'Remote Overwrite', notes: '' }),
      readOnly: true,
    });
    expect(titleEl.value).toBe('Remote Overwrite');

    clearFieldDraft(makeDraftKey('task', 't-flight', 'title'));
    clearFieldDraft(makeDraftKey('task', 't-flight-2', 'title'));
  });

  it('keeps recovery draft intact on second blur while save is pending and aborts Duplicate/Convert when flush fails', async () => {
    // 1. Second blur while save is pending must NOT clear the recovery draft prematurely
    let resolvePending!: (ok: boolean) => void;
    const pendingSave = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          resolvePending = resolve;
        }),
    );
    const pendingView = renderEditor({
      task: makeTask({ id: 't-pend', title: 'Initial', notes: '' }),
      onSaveContent: pendingSave,
    });
    const titleEl = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    await fireEvent.focus(titleEl);
    await fireEvent.input(titleEl, { target: { value: 'Pending title' } });
    const firstBlur = fireEvent.blur(titleEl);

    // Focus and blur again while first save is still in flight
    await fireEvent.focus(titleEl);
    await fireEvent.blur(titleEl);
    expect(loadFieldDraft(makeDraftKey('task', 't-pend', 'title'), 'Initial')).toBe(
      'Pending title',
    );
    expect(titleEl.value).toBe('Pending title');

    resolvePending(true);
    await firstBlur;
    await vi.waitFor(() =>
      expect(loadFieldDraft(makeDraftKey('task', 't-pend', 'title'), 'Initial')).toBeNull(),
    );
    pendingView.view.unmount();

    // 2. Failed flush aborts Duplicate and Convert to Project
    const failSave = vi.fn(async () => false);
    const onDuplicate = vi.fn();
    const failView = renderEditor({
      task: makeTask({ id: 't-abort', title: 'Old', notes: '' }),
      onSaveContent: failSave,
      onDuplicate,
    });
    const abortTitle = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    await fireEvent.focus(abortTitle);
    await fireEvent.input(abortTitle, { target: { value: 'Failing edit' } });

    await fireEvent.keyDown(screen.getByTestId('task-editor-card'), { key: 'd', metaKey: true });
    await vi.waitFor(() => expect(failSave).toHaveBeenCalledTimes(1));
    expect(onDuplicate).not.toHaveBeenCalled();

    await fireEvent.click(screen.getByTestId('editor-more-btn'));
    await fireEvent.click(screen.getByTestId('overflow-convert-project'));
    await vi.waitFor(() => expect(failSave).toHaveBeenCalledTimes(2));
    expect(failView.callbacks.onConvertToProject).not.toHaveBeenCalled();
    expect(failView.callbacks.onClose).not.toHaveBeenCalled();

    clearFieldDraft(makeDraftKey('task', 't-abort', 'title'));
  });

  it('resets drafts on account scope switch without flushing old account, preserves pending notes draft on second blur, and isolates per-task failures', async () => {
    // 1. Account scope switch resets draft cleanly and never flushes previous account's draft
    const scopeSave = vi.fn();
    const scopeView = renderEditor({
      task: makeTask({ id: 't-shared', title: 'Shared title', notes: 'Base' }),
      draftScope: 'acct-a',
      onSaveContent: scopeSave,
    });
    const scopeTitle = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    await fireEvent.focus(scopeTitle);
    await fireEvent.input(scopeTitle, { target: { value: 'Acct A private edit' } });

    await scopeView.view.rerender({
      task: makeTask({ id: 't-shared', title: 'Shared title', notes: 'Base' }),
      draftScope: 'acct-b',
    });
    expect(scopeSave).not.toHaveBeenCalled();
    expect(scopeTitle.value).toBe('Shared title');
    clearFieldDraft(makeDraftKey('task', 't-shared', 'title', 'acct-a'));
    scopeView.view.unmount();

    // 2. Second blur on notes (even with spurious onChange of same text) preserves pending draft
    let resolveNotes!: (ok: boolean) => void;
    const notesSave = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          resolveNotes = resolve;
        }),
    );
    const notesView = renderEditor({
      task: makeTask({ id: 't-md-blur', title: 'Task', notes: 'Base notes' }),
      onSaveContent: notesSave,
    });
    const notesEl = screen.getByTestId('task-editor-notes') as HTMLTextAreaElement;
    await fireEvent.focus(notesEl);
    await fireEvent.input(notesEl, { target: { value: 'Pending md notes' } });
    const firstNotesBlur = fireEvent.blur(notesEl);

    // Focus, fire input with same text (simulating MarkdownNotes onCommit->onChange), and blur again
    await fireEvent.focus(notesEl);
    await fireEvent.input(notesEl, { target: { value: 'Pending md notes' } });
    await fireEvent.blur(notesEl);
    expect(loadFieldDraft(makeDraftKey('task', 't-md-blur', 'notes'), 'Base notes')).toBe(
      'Pending md notes',
    );

    resolveNotes(true);
    await firstNotesBlur;
    await vi.waitFor(() =>
      expect(loadFieldDraft(makeDraftKey('task', 't-md-blur', 'notes'), 'Base notes')).toBeNull(),
    );
    notesView.view.unmount();

    // 3. Failed save for Task A does NOT block actions on Task B after switching tasks,
    //    and Task A's pending save does not block Task B's clean blur or leave stale C on B->C->B
    let resolveB!: (ok: boolean) => void;
    const withdrawSave = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          resolveB = resolve;
        }),
    );
    const withdrawView = renderEditor({
      task: makeTask({ id: 't-withdraw', title: 'A', notes: '' }),
      onSaveContent: withdrawSave,
    });
    const wTitle = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    await fireEvent.focus(wTitle);
    await fireEvent.input(wTitle, { target: { value: 'B' } });
    const blurPendingB = fireEvent.blur(wTitle);

    // While B is pending: type C, then withdraw back to B -> recovery storage must hold B, not stale C!
    await fireEvent.focus(wTitle);
    await fireEvent.input(wTitle, { target: { value: 'C' } });
    expect(loadFieldDraft(makeDraftKey('task', 't-withdraw', 'title'), 'A')).toBe('C');
    await fireEvent.input(wTitle, { target: { value: 'B' } });
    expect(loadFieldDraft(makeDraftKey('task', 't-withdraw', 'title'), 'A')).toBe('B');

    // Switch to Task B while Task A's save is STILL pending -> Task B clean blur adopts remote title
    await withdrawView.view.rerender({
      task: makeTask({ id: 't-clean-b', title: 'B Initial', notes: '' }),
    });
    await fireEvent.focus(wTitle);
    await withdrawView.view.rerender({
      task: makeTask({ id: 't-clean-b', title: 'B Remote', notes: '' }),
    });
    await fireEvent.blur(wTitle);
    expect(wTitle.value).toBe('B Remote');

    resolveB(true);
    await blurPendingB;
    clearFieldDraft(makeDraftKey('task', 't-withdraw', 'title'));
    withdrawView.view.unmount();

    let rejectTaskA!: (err: Error) => void;
    const perTaskSave = vi.fn((id: string) => {
      if (id === 't-a') {
        return new Promise<boolean>((_res, rej) => {
          rejectTaskA = rej;
        });
      }
      return Promise.resolve(true);
    });
    const onDuplicate = vi.fn();
    const switchView = renderEditor({
      task: makeTask({ id: 't-a', title: 'Task A', notes: '' }),
      onSaveContent: perTaskSave,
      onDuplicate,
    });
    const switchTitle = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    await fireEvent.focus(switchTitle);
    await fireEvent.input(switchTitle, { target: { value: 'Task A failing edit' } });

    // Switch to Task B -> starts failing save for Task A
    await switchView.view.rerender({
      task: makeTask({ id: 't-b', title: 'Task B', notes: '' }),
    });
    rejectTaskA(new Error('Task A save failed'));
    await Promise.resolve();

    // Duplicate on Task B succeeds cleanly, unblocked by Task A's failure
    await fireEvent.keyDown(screen.getByTestId('task-editor-card'), { key: 'd', metaKey: true });
    await vi.waitFor(() => expect(onDuplicate).toHaveBeenCalledWith('t-b'));

    clearFieldDraft(makeDraftKey('task', 't-a', 'title'));
  });

  it('opens in soft read-only when editingNotice is active, unlocks on Edit anyway, never shows Edit anyway for Viewers, and keeps personal actions enabled', async () => {
    const onBeginEditing = vi.fn();
    const onEndEditing = vi.fn();
    const onSaveContent = vi.fn();

    const { view } = renderEditor({
      task: makeTask({ id: 't-pres-1', title: 'Collab task', notes: 'Initial' }),
      editingNotice: 'Alice is editing',
      onBeginEditing,
      onEndEditing,
      onSaveContent,
    });

    const banner = screen.getByTestId('task-editor-presence-banner');
    expect(banner).toHaveTextContent('Alice is editing');
    const titleInput = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    const notesInput = screen.getByTestId('task-editor-notes') as HTMLTextAreaElement;

    expect(titleInput).toBeDisabled();
    expect(titleInput).toHaveAttribute('readonly');
    expect(notesInput).toBeDisabled();
    expect(notesInput).toHaveAttribute('readonly');
    // Personal When action remains enabled during soft read-only
    expect(screen.getByTestId('pill-when')).not.toBeDisabled();
    expect(onBeginEditing).not.toHaveBeenCalled();

    // Clicking Edit anyway unlocks text fields and hides the button while keeping quiet notice
    await fireEvent.click(screen.getByTestId('presence-edit-anyway'));
    expect(titleInput).not.toBeDisabled();
    expect(notesInput).not.toBeDisabled();
    expect(screen.getByTestId('task-editor-presence-banner')).toHaveTextContent('Alice is editing');
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();

    // Focusing title emits beginEditing with explicit taskId; blurring commits while keeping open-card presence until close/Viewer downgrade
    await fireEvent.focus(titleInput);
    expect(onBeginEditing).toHaveBeenCalledWith('t-pres-1', 'title');
    await fireEvent.input(titleInput, { target: { value: 'Collab task edited' } });
    await fireEvent.blur(titleInput);
    expect(onSaveContent).toHaveBeenCalledWith('t-pres-1', { title: 'Collab task edited' });
    expect(onEndEditing).not.toHaveBeenCalled();

    // Hard Viewer readOnly ends presence and NEVER renders Edit anyway
    await view.rerender({
      readOnly: true,
      editingNotice: 'Alice is editing',
    });
    expect(onEndEditing).toHaveBeenCalledTimes(1);
    expect(onEndEditing).toHaveBeenCalledWith('t-pres-1');
    expect(screen.getByTestId('task-editor-presence-banner')).toHaveTextContent('Alice is editing');
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();
    expect(titleInput).toBeDisabled();
    clearFieldDraft(makeDraftKey('task', 't-pres-1', 'title'));
  });

  it('never yanks focus when remote presence arrives mid-edit, preserves checklist->title focus transfer, reacquires on visibility restore, and emits exact entity IDs', async () => {
    const began: Array<{ id: string; field?: string }> = [];
    const ended: string[] = [];
    const taskA = makeTask({ id: 't-live-a', title: 'Task A', notes: '' });
    const taskB = makeTask({ id: 't-live-b', title: 'Task B', notes: '' });

    const checklistSlot = createRawSnippet<[ChecklistSlotProps]>((getProps) => ({
      render: () => `<input type="text" data-testid="mock-checklist-input" />`,
      setup: (el) => {
        const input = el as HTMLInputElement;
        const onFocus = () => getProps().onFocusStep?.();
        const onBlur = (e: FocusEvent) => getProps().onBlurStep?.(e);
        input.addEventListener('focus', onFocus);
        input.addEventListener('blur', onBlur);
        return () => {
          input.removeEventListener('focus', onFocus);
          input.removeEventListener('blur', onBlur);
        };
      },
    }));

    const { view } = renderEditor({
      task: taskA,
      editingNotice: null,
      checklistSlot,
      onBeginEditing: (id, field) => began.push({ id, field }),
      onEndEditing: (id) => ended.push(id),
    });

    const titleInput = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    const notesInput = screen.getByTestId('task-editor-notes') as HTMLTextAreaElement;
    const checklistInput = screen.getByTestId('mock-checklist-input') as HTMLInputElement;

    // onMount focused title -> emitted beginEditing('t-live-a', 'title')
    expect(began).toEqual([{ id: 't-live-a', field: 'title' }]);

    // Move focus to checklist, then remote presence arrives -> moving checklist -> title keeps exemption!
    await fireEvent.blur(titleInput, { relatedTarget: checklistInput });
    await fireEvent.focus(checklistInput);
    await view.rerender({
      editingNotice: 'Editing on another device',
    });
    expect(ended).toEqual([]);
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();

    // Transfer checklist -> title must NOT relock title or emit endEditing
    await fireEvent.blur(checklistInput, { relatedTarget: titleInput });
    expect(ended).toEqual([]);
    expect(titleInput).not.toBeDisabled();
    await fireEvent.focus(titleInput);
    await fireEvent.input(titleInput, { target: { value: 'Typing mid-edit' } });
    expect(titleInput.value).toBe('Typing mid-edit');

    // Moving focus from title -> notes updates field without spurious endEditing flicker
    await fireEvent.blur(titleInput, { relatedTarget: notesInput });
    expect(ended).toEqual([]);
    expect(notesInput).not.toBeDisabled();
    await fireEvent.focus(notesInput);
    expect(began).toEqual([
      { id: 't-live-a', field: 'title' },
      { id: 't-live-a', field: 'checklist' },
      { id: 't-live-a', field: 'title' },
      { id: 't-live-a', field: 'notes' },
    ]);

    // Switching entity without blurring first ends presence for outgoing taskA (single shared callback!)
    await view.rerender({
      task: taskB,
      editingNotice: 'Alice is editing',
    });
    expect(ended).toEqual(['t-live-a']);
    expect(titleInput).toBeDisabled();
    expect(screen.getByTestId('presence-edit-anyway')).toBeInTheDocument();

    // Override on taskB, focus title, hide tab -> keeps open-card lease across tab switch;
    // returning visible refreshes heartbeat; pagehide & Escape end lease!
    await fireEvent.click(screen.getByTestId('presence-edit-anyway'));
    await fireEvent.focus(titleInput);
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    expect(ended).toEqual(['t-live-a']);

    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
    document.dispatchEvent(new Event('visibilitychange'));
    expect(began[began.length - 1]).toEqual({ id: 't-live-b', field: 'title' });

    // Escape close -> emits endEditing for taskB
    await fireEvent.keyDown(screen.getByTestId('task-editor-card'), { key: 'Escape' });
    expect(ended).toEqual(['t-live-a', 't-live-b']);

    clearFieldDraft(makeDraftKey('task', 't-live-a', 'title'));
    clearFieldDraft(makeDraftKey('task', 't-live-b', 'title'));
  });

  it('keeps recovered storage drafts in soft read-only without saving until Edit anyway is clicked', async () => {
    const taskId = 't-rec-soft';
    saveFieldDraft(makeDraftKey('task', taskId, 'title'), 'Recovered from another tab', 'Persisted');
    const onSaveContent = vi.fn();
    const onBeginEditing = vi.fn();

    const { view } = renderEditor({
      task: makeTask({ id: taskId, title: 'Persisted', notes: '' }),
      editingNotice: 'Alice is editing',
      onSaveContent,
      onBeginEditing,
    });

    const titleInput = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    // Draft text is preserved visually, yet input remains soft-locked with Edit anyway button
    expect(titleInput.value).toBe('Recovered from another tab');
    expect(titleInput).toBeDisabled();
    expect(screen.getByTestId('presence-edit-anyway')).toBeInTheDocument();
    expect(onBeginEditing).not.toHaveBeenCalled();

    // Hiding tab or switching away while soft-locked must NOT save or clear the recovered draft
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    expect(onSaveContent).not.toHaveBeenCalled();
    expect(loadFieldDraft(makeDraftKey('task', taskId, 'title'), 'Persisted')).toBe(
      'Recovered from another tab',
    );
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });

    // Clicking Edit anyway unlocks editing and allows saving the recovered draft
    await fireEvent.click(screen.getByTestId('presence-edit-anyway'));
    expect(titleInput).not.toBeDisabled();
    await fireEvent.focus(titleInput);
    await fireEvent.blur(titleInput);
    expect(onSaveContent).toHaveBeenCalledWith(taskId, { title: 'Recovered from another tab' });

    view.unmount();
    clearFieldDraft(makeDraftKey('task', taskId, 'title'));
  });

  it('keeps open-card lease across window/input blur and tab switch while isolating untouched recovered notes drafts when remote presence arrives', async () => {
    const taskId = 't-field-iso';
    saveFieldDraft(makeDraftKey('task', taskId, 'notes'), 'Recovered untouched notes', 'Saved notes');
    const onSaveContent = vi.fn();
    const ended: string[] = [];

    const notesSlot = createRawSnippet<[NotesSlotProps]>(() => ({
      render: () => `<div role="textbox" tabindex="0" data-testid="mock-md-preview">Preview</div>`,
    }));

    const { view } = renderEditor({
      task: makeTask({ id: taskId, title: 'Saved title', notes: 'Saved notes' }),
      editingNotice: null,
      notesSlot,
      onSaveContent,
      onBeginEditing: vi.fn(),
      onEndEditing: (id) => ended.push(id),
    });

    const titleInput = screen.getByTestId('task-editor-title') as HTMLTextAreaElement;
    const preview = screen.getByTestId('mock-md-preview');

    // Edit title, then blur (e.g. moving focus to preview or another browser window) ->
    // saves title while keeping open-card presence active so a 2nd browser sees "Editing on another device"!
    await fireEvent.input(titleInput, { target: { value: 'Edited title' } });
    await fireEvent.blur(titleInput, { relatedTarget: preview });
    expect(onSaveContent).toHaveBeenCalledWith(taskId, { title: 'Edited title' });
    expect(ended).toEqual([]);

    // Later remote presence arrives (e.g. 2nd browser clicked Edit anyway) ->
    // 1st browser stays unlocked (owns open editor), yet hiding must NOT flush untouched recovered notes draft!
    await view.rerender({
      task: makeTask({ id: taskId, title: 'Edited title', notes: 'Saved notes' }),
      editingNotice: 'Alice is editing',
    });
    expect(titleInput).not.toBeDisabled();
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();

    onSaveContent.mockClear();
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    expect(onSaveContent).not.toHaveBeenCalled();
    expect(ended).toEqual([]);
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });

    // Closing or pagehide releases the open-card presence cleanly
    window.dispatchEvent(new Event('pagehide'));
    expect(ended).toEqual([taskId]);

    view.unmount();
    clearFieldDraft(makeDraftKey('task', taskId, 'title'));
    clearFieldDraft(makeDraftKey('task', taskId, 'notes'));
  });
});

describe('TagManagerView', () => {
  it('renders nested tag hierarchy, ← Back, create, rename, non-destructive delete, and ⌥1–⌥6 quick keys', async () => {
    const onBack = vi.fn();
    const onCreateTag = vi.fn();
    const onUpdateTag = vi.fn();
    const onDeleteTag = vi.fn();

    render(TagManagerView, {
      props: {
        tags: SAMPLE_TAGS,
        tagUsageCounts: new Map([['tag-work', 3]]),
        onBack,
        onCreateTag,
        onUpdateTag,
        onDeleteTag,
      },
    });

    // Nested depth: tag-release is a child of tag-work
    expect(screen.getByTestId('tag-mgr-row-tag-work')).toHaveAttribute('data-depth', '0');
    expect(screen.getByTestId('tag-mgr-row-tag-release')).toHaveAttribute('data-depth', '1');

    // Create nested tag with ⌥4 quick key
    await fireEvent.input(screen.getByTestId('tag-manager-new-name'), {
      target: { value: 'ops' },
    });
    await fireEvent.change(screen.getByTestId('tag-manager-new-parent'), {
      target: { value: 'tag-work' },
    });
    await fireEvent.change(screen.getByTestId('tag-manager-new-slot'), {
      target: { value: '4' },
    });
    await fireEvent.submit(screen.getByTestId('tag-manager-create-form'));
    expect(onCreateTag).toHaveBeenCalledWith({
      name: 'ops',
      parentId: 'tag-work',
      shortcutSlot: 4,
    });

    // Rename tag
    await fireEvent.click(screen.getByTestId('tag-mgr-rename-tag-deep'));
    const renameInput = screen.getByTestId('tag-mgr-rename-input-tag-deep');
    await fireEvent.input(renameInput, { target: { value: 'deep-focus' } });
    await fireEvent.click(screen.getByTestId('tag-mgr-save-tag-deep'));
    expect(onUpdateTag).toHaveBeenCalledWith({
      tagId: 'tag-deep',
      name: 'deep-focus',
      parentId: null,
      shortcutSlot: null,
    });

    // Reassign quick key slot ⌥3
    await fireEvent.change(screen.getByTestId('tag-mgr-slot-tag-work'), {
      target: { value: '3' },
    });
    expect(onUpdateTag).toHaveBeenCalledWith({
      tagId: 'tag-work',
      name: 'work',
      parentId: null,
      shortcutSlot: 3,
    });

    // Non-destructive delete
    await fireEvent.click(screen.getByTestId('tag-mgr-delete-tag-release'));
    expect(onDeleteTag).toHaveBeenCalledWith('tag-release');

    // Back button
    await fireEvent.click(screen.getByTestId('tag-manager-back'));
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it('excludes self and all descendants from parent select to prevent reparenting cycles', async () => {
    const nestedTags: TagEntity[] = [
      ...SAMPLE_TAGS,
      { id: 'tag-qa', name: 'qa', parent_id: 'tag-release', shortcut_slot: null },
    ];

    render(TagManagerView, {
      props: {
        tags: nestedTags,
        onBack: vi.fn(),
        onCreateTag: vi.fn(),
        onUpdateTag: vi.fn(),
        onDeleteTag: vi.fn(),
      },
    });

    await fireEvent.click(screen.getByTestId('tag-mgr-rename-tag-work'));
    const parentSelect = screen.getByTestId('tag-mgr-parent-select-tag-work') as HTMLSelectElement;
    const optionValues = Array.from(parentSelect.options).map((o) => o.value);

    expect(optionValues).toContain('');
    expect(optionValues).toContain('tag-deep');
    expect(optionValues).not.toContain('tag-work');
    expect(optionValues).not.toContain('tag-release');
    expect(optionValues).not.toContain('tag-qa');
  });

  it('respects ArrowDown highlight over exact query match on Enter in TagPicker', async () => {
    const { default: TagPicker } = await import('./pickers/TagPicker.svelte');
    const onToggleTag = vi.fn();
    const onCreateTag = vi.fn();
    const tags: TagEntity[] = [
      { id: 'tag-work', name: 'work', parent_id: null, shortcut_slot: null },
      { id: 'tag-workshop', name: 'workshop', parent_id: null, shortcut_slot: null },
    ];

    render(TagPicker, {
      props: {
        open: true,
        allTags: tags,
        directTagIds: [],
        onToggleTag,
        onCreateTag,
      },
    });

    const search = screen.getByTestId('tag-picker-search');
    await fireEvent.input(search, { target: { value: 'work' } });
    await fireEvent.keyDown(search, { key: 'ArrowDown' });
    await fireEvent.keyDown(search, { key: 'Enter' });

    expect(onToggleTag).toHaveBeenCalledWith('tag-workshop');
    expect(onCreateTag).not.toHaveBeenCalled();
  });
});
