import { fireEvent, render, screen } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import type {
  Area,
  DomainAction,
  EngineClient,
  Project,
  Task,
  UserTaskPlan,
} from '../../lib/engine/client';
import type { HeadingEntity, TagEntity } from '../views/model';
import AreaView from './AreaView.svelte';
import ProjectView from './ProjectView.svelte';

const TODAY = '2026-11-27';

function makeProject(overrides: Partial<Project> & { id: string; title: string }): Project {
  return {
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
    ...overrides,
  };
}

function makeArea(overrides: Partial<Area> & { id: string; name: string }): Area {
  return {
    tag_ids: [],
    created_by: 'u1',
    updated_by: 'u1',
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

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

function makePlan(task_id: string, planning: UserTaskPlan['planning']): UserTaskPlan {
  return {
    user_id: 'u1',
    task_id,
    planning,
    evening_intent: false,
    today_order: null,
    updated_at: 1,
  };
}

function makeMockEngine(): { client: EngineClient; dispatched: DomainAction[] } {
  const dispatched: DomainAction[] = [];
  const client = {
    init: vi.fn(),
    dispatch: vi.fn(async (action: DomainAction) => {
      dispatched.push(action);
      return {
        op: {
          meta: { op_id: 'op1', actor_id: 'u1', actor_type: 'human', timestamp_ms: 1 },
          action,
          synced: false,
        },
        affected_ids: [],
        snapshot_json: '{}',
        entity_deltas: {
          upserted_entities: [],
          deleted_entities: [],
          upserted_user_plans: [],
          deleted_user_plans: [],
          upserted_orders: [],
          deleted_order_keys: [],
        },
      };
    }),
    queryView: vi.fn(),
    subscribe: vi.fn(() => () => {}),
    exportJson: vi.fn(async () => JSON.stringify({ tasks: [], projects: [], areas: [] })),
    importJson: vi.fn(),
    parseQuickEntry: vi.fn(),
    getUserId: vi.fn(() => 'u1'),
    close: vi.fn(),
  } as unknown as EngineClient;

  return { client, dispatched };
}

describe('ProjectView (v57)', () => {
  it('renders single-row metadata bar, effort sum, inline + Heading creator, rename & archive, and Later disclosure', async () => {
    const { client, dispatched } = makeMockEngine();
    const onMutated = vi.fn();
    const project = makeProject({
      id: 'p1',
      title: 'Website Launch',
      notes: 'Ship **v1** by Friday',
      deadline: '2026-12-05',
      tag_ids: ['tag1'],
    });
    const tags: TagEntity[] = [{ id: 'tag1', name: 'web', parent_id: null, shortcut_slot: null }];
    const headings: HeadingEntity[] = [
      { id: 'h1', project_id: 'p1', title: 'Design', archived_at: null },
    ];
    const tasks: Task[] = [
      makeTask({
        id: 't1',
        title: 'Finalize hero',
        effort_minutes: 30,
        parent: { project: { project_id: 'p1', heading_id: 'h1' } },
      }),
      makeTask({
        id: 't2',
        title: 'Write release notes',
        effort_minutes: 45,
        parent: { project: { project_id: 'p1', heading_id: null } },
      }),
      makeTask({
        id: 't3',
        title: 'Explore dark icons',
        parent: { project: { project_id: 'p1', heading_id: null } },
      }),
    ];
    const plans: UserTaskPlan[] = [makePlan('t3', 'someday')];

    const { container } = render(ProjectView, {
      props: {
        project,
        tasks,
        plans,
        projects: [project],
        areas: [],
        tags,
        headings,
        todayIso: TODAY,
        userId: 'u1',
        engineClient: client,
        onMutated,
      },
    });

    // Zero modal <dialog>
    expect(container.querySelectorAll('dialog')).toHaveLength(0);

    // Metadata bar displays tags + summed effort (30 + 45 = 75m -> 1h 15m)
    expect(screen.getByTestId('proj-meta-bar')).toBeInTheDocument();
    expect(screen.getByTestId('proj-tags-pill')).toHaveTextContent('#web');
    expect(screen.getByTestId('proj-effort-sum')).toHaveTextContent('1h 15m');

    // Notes render live Markdown with zero formatting toolbar
    expect(screen.getByTestId('proj-notes-preview').querySelector('strong')).toHaveTextContent('v1');
    expect(container.querySelector('[data-rich-cmd]')).toBeNull();

    // Later disclosure hides Someday child task until expanded
    expect(screen.queryByTestId('project-later-list')).toBeNull();
    await fireEvent.click(screen.getByTestId('toggle-later'));
    expect(screen.getByTestId('project-later-list')).toHaveTextContent('Explore dark icons');

    // Inline + Heading creator (zero <dialog>)
    await fireEvent.click(screen.getByTestId('proj-add-heading-inline'));
    const headingInput = screen.getByTestId('inline-heading-input');
    await fireEvent.input(headingInput, { target: { value: 'Engineering' } });
    await fireEvent.submit(screen.getByTestId('inline-heading-form'));

    expect(
      dispatched.some(
        (a) =>
          (a as unknown as { type: string; title?: string }).type === 'create_heading' &&
          (a as unknown as { title?: string }).title === 'Engineering',
      ),
    ).toBe(true);

    // Click-to-rename existing heading
    await fireEvent.click(screen.getByTestId('heading-title-h1'));
    const renameInput = screen.getByTestId('heading-rename-input-h1');
    await fireEvent.input(renameInput, { target: { value: 'Visual Design' } });
    await fireEvent.submit(screen.getByTestId('heading-rename-form-h1'));
    expect(
      dispatched.some(
        (a) =>
          (a as unknown as { type: string; title?: string }).type === 'rename_heading' &&
          (a as unknown as { title?: string }).title === 'Visual Design',
      ),
    ).toBe(true);

    // Archive heading
    await fireEvent.click(screen.getByTestId('archive-heading-h1'));
    expect(
      dispatched.some(
        (a) =>
          (a as unknown as { type: string; heading_id?: string }).type === 'archive_heading' &&
          (a as unknown as { heading_id?: string }).heading_id === 'h1',
      ),
    ).toBe(true);
  });

  it('opens overflow menu in FloatingSurface and cascades project completion with inline confirmation', async () => {
    const { client, dispatched } = makeMockEngine();
    const project = makeProject({ id: 'p1', title: 'Q4 Audit' });
    const tasks: Task[] = [
      makeTask({
        id: 't1',
        title: 'Verify ledger',
        parent: { project: { project_id: 'p1', heading_id: null } },
      }),
    ];

    render(ProjectView, {
      props: {
        project,
        tasks,
        plans: [],
        projects: [project],
        areas: [],
        tags: [],
        headings: [],
        todayIso: TODAY,
        userId: 'u1',
        engineClient: client,
      },
    });

    await fireEvent.click(screen.getByTestId('proj-more-btn'));
    expect(screen.getByTestId('proj-more-menu')).toBeInTheDocument();
    expect(screen.getByTestId('proj-menu-add-heading')).toBeInTheDocument();
    expect(screen.getByTestId('proj-menu-someday')).toBeInTheDocument();
    expect(screen.getByTestId('proj-menu-duplicate')).toBeInTheDocument();
    expect(screen.getByTestId('proj-menu-trash')).toBeInTheDocument();

    await fireEvent.click(screen.getByTestId('proj-menu-complete'));
    expect(screen.getByTestId('proj-complete-confirm')).toHaveTextContent('1 open task');

    await fireEvent.click(screen.getByTestId('proj-complete-confirm-btn'));
    expect(dispatched).toContainEqual({
      type: 'complete_project',
      project_id: 'p1',
    });
  });
});

describe('AreaView', () => {
  it('renders direct Area tags, Project health cards with Next preview and %, loose tasks, and parked Someday projects', async () => {
    const area = makeArea({ id: 'a1', name: 'Work', tag_ids: ['tag1'] });
    const tags: TagEntity[] = [{ id: 'tag1', name: 'focus', parent_id: null, shortcut_slot: null }];
    const activeProj = makeProject({ id: 'p1', title: 'Alpha Launch', area_id: 'a1', planning: 'active' });
    const somedayProj = makeProject({ id: 'p2', title: 'Future Rewrite', area_id: 'a1', planning: 'someday' });
    const tasks: Task[] = [
      makeTask({
        id: 't1',
        title: 'Done step',
        lifecycle: { status: 'completed', at: 100 },
        parent: { project: { project_id: 'p1', heading_id: null } },
      }),
      makeTask({
        id: 't2',
        title: 'Prepare beta invite',
        effort_minutes: 25,
        parent: { project: { project_id: 'p1', heading_id: null } },
      }),
      makeTask({
        id: 't3',
        title: 'Renew domain',
        parent: { area: 'a1' },
      }),
    ];

    const onOpenProject = vi.fn();
    render(AreaView, {
      props: {
        area,
        tasks,
        plans: [],
        projects: [activeProj, somedayProj],
        areas: [area],
        tags,
        todayIso: TODAY,
        userId: 'u1',
        onOpenProject,
      },
    });

    // Direct area tags
    expect(screen.getByTestId('area-tag-focus')).toHaveTextContent('#focus');

    // Active project health card: 1/2 · 50%, ↳ Next: Prepare beta invite
    const card = screen.getByTestId('proj-card-p1');
    expect(screen.getByTestId('proj-card-pct-p1')).toHaveTextContent('1/2 · 50%');
    expect(screen.getByTestId('proj-card-next-p1')).toHaveTextContent('↳ Next:');
    expect(screen.getByTestId('proj-card-next-p1')).toHaveTextContent('Prepare beta invite');
    expect(card.querySelector('svg.progress-pie')).not.toBeNull();

    // Loose area task
    expect(screen.getByTestId('area-loose-list')).toHaveTextContent('Renew domain');

    // Parked Someday project card
    expect(screen.getByTestId('area-someday-projects-grid')).toContainElement(
      screen.getByTestId('proj-card-p2'),
    );

    await fireEvent.click(card);
    expect(onOpenProject).toHaveBeenCalledWith('p1');
  });
});
