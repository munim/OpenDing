import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';
import { describe, expect, it, vi } from 'vitest';
import { clearFieldDraft, loadFieldDraft, makeDraftKey, saveFieldDraft } from '../../lib/drafts';
import { toast } from '../../lib/ui/toastStore.svelte';
import type {
  Area,
  DomainAction,
  EngineClient,
  OrderEntry,
  Project,
  Task,
  UserTaskPlan,
} from '../../lib/engine/client';
import type { HeadingEntity, TagEntity } from '../views/model';
import { TaskUndoStack, type UndoEntry } from '../task-editor/undo';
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
      { id: 'h2', project_id: 'p1', title: 'Launch', archived_at: null },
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

    const emptyHeading = screen.getByTestId('project-heading-section-h2');
    expect(emptyHeading).toHaveAttribute('data-heading-id', 'h2');
    expect(emptyHeading.querySelector('[data-heading-dropzone]')).toHaveTextContent(
      'No active tasks under this heading.',
    );

    // Notes render live Markdown with zero formatting toolbar
    expect(screen.getByTestId('proj-notes-preview').querySelector('strong')).toHaveTextContent('v1');
    expect(container.querySelector('[data-rich-cmd]')).toBeNull();

    // Later disclosure hides Someday child task until expanded
    expect(screen.queryByTestId('project-later-list')).toBeNull();
    await fireEvent.click(screen.getByTestId('toggle-later'));
    expect(screen.getByTestId('project-later-list')).toHaveTextContent('Explore dark icons');

    // Duplicate inline + Heading pill and inline task creation triggers are removed
    expect(screen.queryByTestId('proj-add-heading-inline')).not.toBeInTheDocument();
    expect(screen.queryByTestId('project-inline-create-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('heading-add-task-h1')).not.toBeInTheDocument();

    // Add Heading via project overflow menu opens inline heading creator (zero <dialog>)
    await fireEvent.click(screen.getByTestId('proj-more-btn'));
    await fireEvent.click(screen.getByTestId('proj-menu-add-heading'));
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

  it('cascades complete_task for remaining open child tasks when WASM only completes the project, and Undo restores both', async () => {
    const project = makeProject({ id: 'p1', title: 'Cascade Release' });
    const openTask1 = makeTask({
      id: 't1',
      title: 'Step one',
      parent: { project: { project_id: 'p1', heading_id: null } },
    });
    const openTask2 = makeTask({
      id: 't2',
      title: 'Step two',
      parent: { project: { project_id: 'p1', heading_id: null } },
    });
    const trashedTask = makeTask({
      id: 't3',
      title: 'Trashed step',
      trashed_at: 123,
      parent: { project: { project_id: 'p1', heading_id: null } },
    });

    let currentSnap = {
      tasks: [openTask1, openTask2, trashedTask],
      user_task_plans: [],
      projects: [project],
      areas: [],
      headings: [],
      checklist_items: [],
      tags: [],
      reminders: [],
      repeat_templates: [],
      order_entries: [],
      external_refs: [],
      share_grants: [],
    };
    const dispatched: DomainAction[] = [];
    const client = {
      init: vi.fn(),
      dispatch: vi.fn(async (action: DomainAction) => {
        dispatched.push(action);
        if (action.type === 'complete_project') {
          // Simulate opending-wasm M0 behavior: only completes the project, not child tasks
          currentSnap = {
            ...currentSnap,
            projects: currentSnap.projects.map((p) =>
              p.id === action.project_id ? { ...p, lifecycle: { status: 'completed', at: 500 } } : p,
            ),
          };
        } else if (action.type === 'complete_task') {
          currentSnap = {
            ...currentSnap,
            tasks: currentSnap.tasks.map((t) =>
              t.id === action.task_id ? { ...t, lifecycle: { status: 'completed', at: 500 } } : t,
            ),
          };
        } else if (action.type === 'log_completed') {
          const taskIds = new Set(action.task_ids);
          const projectIds = new Set(action.project_ids);
          currentSnap = {
            ...currentSnap,
            projects: currentSnap.projects.map((p) =>
              projectIds.has(p.id) && p.logged_at === null ? { ...p, logged_at: 600 } : p,
            ),
            tasks: currentSnap.tasks.map((t) =>
              taskIds.has(t.id) && t.logged_at === null ? { ...t, logged_at: 600 } : t,
            ),
          };
        }
        return {
          op: { meta: { op_id: 'op', actor_id: 'u1', actor_type: 'human', timestamp_ms: 500 }, action, synced: false },
          affected_ids: [],
          snapshot_json: JSON.stringify(currentSnap),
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
      exportJson: vi.fn(async () => JSON.stringify(currentSnap)),
      importJson: vi.fn(async (payload: string) => {
        currentSnap = JSON.parse(payload);
        return {
          tasks: currentSnap.tasks.length,
          user_task_plans: 0,
          projects: currentSnap.projects.length,
          areas: 0,
          headings: 0,
          checklist_items: 0,
          tags: 0,
          reminders: 0,
          repeat_templates: 0,
          order_entries: 0,
          external_refs: 0,
          share_grants: 0,
        };
      }),
      queryView: vi.fn(),
      subscribe: vi.fn(() => () => {}),
      parseQuickEntry: vi.fn(),
      getUserId: vi.fn(() => 'u1'),
      close: vi.fn(),
    } as unknown as EngineClient;

    const { dispatchCompleteProject } = await import('./actions');
    const result = await dispatchCompleteProject(client, 'p1');

    expect(result.dispatched).toBe(true);
    expect(result.cascadedTaskIds).toEqual(['t1', 't2']);
    expect(dispatched).toContainEqual({ type: 'complete_project', project_id: 'p1' });
    expect(dispatched).toContainEqual({ type: 'complete_task', task_id: 't1', completed_by: 'u1' });
    expect(dispatched).toContainEqual({ type: 'complete_task', task_id: 't2', completed_by: 'u1' });
    expect(dispatched).toContainEqual({
      type: 'log_completed',
      task_ids: ['t1', 't2'],
      project_ids: ['p1'],
    });
    expect(dispatched.some((a) => a.type === 'complete_task' && a.task_id === 't3')).toBe(false);
    expect(currentSnap.projects[0]?.lifecycle.status).toBe('completed');
    expect(currentSnap.projects[0]?.logged_at).toBe(600);
    expect(currentSnap.tasks[0]?.lifecycle.status).toBe('completed');
    expect(currentSnap.tasks[0]?.logged_at).toBe(600);
    expect(currentSnap.tasks[1]?.lifecycle.status).toBe('completed');
    expect(currentSnap.tasks[1]?.logged_at).toBe(600);
    expect(currentSnap.tasks[2]?.logged_at).toBeNull();

    // Undo via saved pre-completion snapshot restores project AND cascaded child tasks (open & unlogged)
    expect(result.previousSnapshotJson).not.toBeNull();
    await client.importJson(result.previousSnapshotJson!);
    expect(currentSnap.projects[0]?.lifecycle.status).toBe('open');
    expect(currentSnap.projects[0]?.logged_at).toBeNull();
    expect(currentSnap.tasks[0]?.lifecycle.status).toBe('open');
    expect(currentSnap.tasks[0]?.logged_at).toBeNull();
    expect(currentSnap.tasks[1]?.lifecycle.status).toBe('open');
    expect(currentSnap.tasks[1]?.logged_at).toBeNull();

    // Explicit manual logMode completes project and child tasks without dispatching log_completed
    dispatched.length = 0;
    const manualRes = await dispatchCompleteProject(client, 'p1', 'manual');
    expect(manualRes.dispatched).toBe(true);
    expect(dispatched.some((a) => a.type === 'log_completed')).toBe(false);
    expect(currentSnap.projects[0]?.lifecycle.status).toBe('completed');
    expect(currentSnap.projects[0]?.logged_at).toBeNull();
    expect(currentSnap.tasks[0]?.logged_at).toBeNull();
  });

  it('protects focused project title, notes, and heading rename from remote updates, recovers notes draft, and flushes on visibilitychange/pagehide & switch', async () => {
    const { client, dispatched } = makeMockEngine();
    const project1 = makeProject({
      id: 'p-sync-1',
      title: 'Project Alpha',
      notes: 'Saved notes',
    });
    const heading1: HeadingEntity = {
      id: 'h-sync-1',
      project_id: 'p-sync-1',
      title: 'Phase 1',
      archived_at: null,
    };

    saveFieldDraft(makeDraftKey('project', 'p-sync-1', 'notes'), 'Recovered proj notes', 'Saved notes');

    const { rerender } = render(ProjectView, {
      props: {
        project: project1,
        tasks: [],
        plans: [],
        projects: [project1],
        areas: [],
        tags: [],
        headings: [heading1],
        checklistItems: [],
        orderEntries: [],
        todayIso: TODAY,
        userId: 'u1',
        engineClient: client,
      },
    });

    // Recovered notes draft is displayed and flushed on visibilitychange hidden
    expect(screen.getByTestId('proj-notes-preview')).toHaveTextContent('Recovered proj notes');
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    await vi.waitFor(() => {
      expect(dispatched).toContainEqual(
        expect.objectContaining({
          type: 'update_project',
          project_id: 'p-sync-1',
          notes: 'Recovered proj notes',
        }),
      );
      expect(loadFieldDraft(makeDraftKey('project', 'p-sync-1', 'notes'), 'Saved notes')).toBeNull();
    });
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });

    // Start editing project title; remote update arrives while focused
    dispatched.length = 0;
    await fireEvent.click(screen.getByTestId('proj-title').querySelector('button')!);
    const titleInput = screen.getByTestId('proj-title-input') as HTMLInputElement;
    expect(titleInput.value).toBe('Project Alpha');

    await rerender({
      project: makeProject({
        id: 'p-sync-1',
        title: 'Project Alpha Remote',
        notes: 'Recovered proj notes',
      }),
    });
    // Input stays open and untouched while focused
    expect(screen.getByTestId('proj-title-input')).toHaveValue('Project Alpha');

    // Clean blur adopts remote title without dispatching
    await fireEvent.blur(titleInput);
    expect(dispatched).toHaveLength(0);
    expect(screen.getByTestId('proj-title')).toHaveTextContent('Project Alpha Remote');

    // Start renaming heading; remote snapshot arrives while focused
    await fireEvent.click(screen.getByTestId('heading-title-h-sync-1'));
    const headingInput = screen.getByTestId('heading-rename-input-h-sync-1') as HTMLInputElement;
    await fireEvent.input(headingInput, { target: { value: 'Phase 1 Local' } });
    await rerender({
      project: makeProject({
        id: 'p-sync-1',
        title: 'Project Alpha Remote',
        notes: 'Recovered proj notes',
      }),
      headings: [{ ...heading1, title: 'Phase 1 Remote' }],
    });
    expect(screen.getByTestId('heading-rename-input-h-sync-1')).toHaveValue('Phase 1 Local');
    await fireEvent.blur(headingInput);
    expect(dispatched).toContainEqual({
      type: 'rename_heading',
      heading_id: 'h-sync-1',
      title: 'Phase 1 Local',
    });

    // Edit project notes and switch project.id -> flushes old project notes and resets cleanly
    dispatched.length = 0;
    await fireEvent.click(screen.getByTestId('proj-notes-preview'));
    const notesInput = screen.getByTestId('proj-notes-input') as HTMLTextAreaElement;
    await fireEvent.input(notesInput, { target: { value: 'Notes before switch' } });

    const project2 = makeProject({ id: 'p-sync-2', title: 'Project Beta', notes: 'Beta notes' });
    await rerender({
      project: project2,
      projects: [project1, project2],
      headings: [],
    });

    await vi.waitFor(() => {
      expect(dispatched).toContainEqual(
        expect.objectContaining({
          type: 'update_project',
          project_id: 'p-sync-1',
          notes: 'Notes before switch',
        }),
      );
    });
    expect(screen.getByTestId('proj-title')).toHaveTextContent('Project Beta');
    expect(screen.getByTestId('proj-notes-preview')).toHaveTextContent('Beta notes');

    clearFieldDraft(makeDraftKey('project', 'p-sync-1', 'notes'));
    clearFieldDraft(makeDraftKey('project', 'p-sync-1', 'title'));
    clearFieldDraft(makeDraftKey('project', 'p-sync-2', 'notes'));
  });

  it('uses outgoing project readOnly permission on project switch, resets drafts on Viewer downgrade, and preserves draft on failed save', async () => {
    let failDispatch = false;
    const dispatched: DomainAction[] = [];
    const client = {
      dispatch: vi.fn(async (action: DomainAction) => {
        if (failDispatch) throw new Error('disk full');
        dispatched.push(action);
        return {
          op: { meta: { op_id: 'op1', actor_id: 'u1', actor_type: 'human', timestamp_ms: 1 }, action, synced: false },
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
      exportJson: vi.fn(async () => '{}'),
    } as unknown as EngineClient;

    const projA = makeProject({ id: 'p-ro-1', title: 'Project One', notes: 'Persisted One' });
    const projB = makeProject({ id: 'p-ro-2', title: 'Project Two', notes: 'Persisted Two' });

    const { rerender } = render(ProjectView, {
      props: {
        project: projA,
        tasks: [],
        plans: [],
        projects: [projA, projB],
        areas: [],
        tags: [],
        headings: [],
        checklistItems: [],
        orderEntries: [],
        todayIso: TODAY,
        userId: 'u1',
        engineClient: client,
        shareRole: 'editor',
      },
    });

    // Failed notes save keeps local crash-recovery draft intact
    failDispatch = true;
    await fireEvent.click(screen.getByTestId('proj-notes-preview'));
    const notesInput = screen.getByTestId('proj-notes-input') as HTMLTextAreaElement;
    await fireEvent.input(notesInput, { target: { value: 'Unsaved local notes' } });
    await fireEvent.blur(notesInput);
    await vi.waitFor(() => expect(client.dispatch).toHaveBeenCalledTimes(1));
    expect(loadFieldDraft(makeDraftKey('project', 'p-ro-1', 'notes'), 'Persisted One')).toBe(
      'Unsaved local notes',
    );

    // Same-project downgrade to Viewer resets displayed notes back to persisted value
    failDispatch = false;
    await rerender({
      project: projA,
      shareRole: 'viewer',
    });
    expect(screen.getByTestId('proj-notes-preview')).toHaveTextContent('Persisted One');

    // Switching from Viewer projA to editable projB must NOT dispatch any write for outgoing Viewer projA
    dispatched.length = 0;
    await rerender({
      project: projB,
      shareRole: 'editor',
    });
    expect(dispatched).toHaveLength(0);

    // Same-update demotion + project switch: canEditProject returns false for outgoing projB -> no dispatch!
    let projBEditable = true;
    const onSaveProjectNotes = vi.fn(async () => true);
    await rerender({
      project: projB,
      shareRole: 'editor',
      canEditProject: (pid: string) => (pid === 'p-ro-2' ? projBEditable : true),
      onSaveProjectNotes,
    });
    await fireEvent.click(screen.getByTestId('proj-notes-preview'));
    const projBNotes = screen.getByTestId('proj-notes-input') as HTMLTextAreaElement;
    await fireEvent.input(projBNotes, { target: { value: 'Dirty before same-tick demotion' } });

    // Demote projB AND switch directly to editable projA in the same update
    projBEditable = false;
    await rerender({
      project: projA,
      shareRole: 'editor',
      canEditProject: (pid: string) => (pid === 'p-ro-2' ? projBEditable : true),
      onSaveProjectNotes,
    });
    expect(onSaveProjectNotes).not.toHaveBeenCalled();

    clearFieldDraft(makeDraftKey('project', 'p-ro-1', 'notes'));
    clearFieldDraft(makeDraftKey('project', 'p-ro-2', 'notes'));
  });

  it('supports soft read-only presence banner, recovered draft lock, Edit anyway unlock, Viewer suppression, mid-edit protection, visibility restore, and project-scoped focus/blur/switch emission', async () => {
    const began: Array<{ id: string; field?: string }> = [];
    const ended: string[] = [];
    const projA = makeProject({ id: 'p-pres-a', title: 'Alpha', notes: 'Alpha notes' });
    const projB = makeProject({ id: 'p-pres-b', title: 'Beta', notes: 'Beta notes' });
    saveFieldDraft(makeDraftKey('project', projA.id, 'notes'), 'Recovered Alpha notes', 'Alpha notes');
    const onSaveProjectNotes = vi.fn(async () => true);

    const { rerender } = render(ProjectView, {
      props: {
        project: projA,
        tasks: [],
        plans: [],
        projects: [projA, projB],
        areas: [],
        tags: [],
        headings: [],
        checklistItems: [],
        orderEntries: [],
        todayIso: TODAY,
        userId: 'u1',
        shareRole: 'editor',
        editingNotice: 'Alice is editing',
        onSaveProjectNotes,
        onBeginEditing: (id, field) => began.push({ id, field }),
        onEndEditing: (id) => ended.push(id),
      },
    });

    // Recovered draft stays soft read-only and is NOT flushed on hide until Edit anyway
    expect(screen.getByTestId('project-presence-banner')).toHaveTextContent('Alice is editing');
    const titleBtn = screen.getByTestId('proj-title').querySelector('button')!;
    expect(titleBtn).toBeDisabled();
    expect(screen.getByTestId('proj-notes-preview')).toHaveAttribute('role', 'region');
    expect(screen.getByTestId('proj-notes-preview')).toHaveTextContent('Recovered Alpha notes');
    expect(began).toEqual([]);
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    expect(onSaveProjectNotes).not.toHaveBeenCalled();
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });

    // Edit anyway unlocks title and notes
    await fireEvent.click(screen.getByTestId('presence-edit-anyway'));
    expect(titleBtn).not.toBeDisabled();
    expect(screen.getByTestId('proj-notes-preview')).toHaveAttribute('role', 'textbox');
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();

    // Edit notes -> emits beginEditing('p-pres-a', 'notes'); switch project A -> B without blurring -> emits endEditing('p-pres-a') via single shared callback!
    await fireEvent.click(screen.getByTestId('proj-notes-preview'));
    const notesInput = screen.getByTestId('proj-notes-input') as HTMLTextAreaElement;
    await fireEvent.focus(notesInput);
    expect(began).toEqual([{ id: 'p-pres-a', field: 'notes' }]);

    await rerender({
      project: projB,
      editingNotice: null,
    });
    expect(ended).toEqual(['p-pres-a']);

    // Mid-edit remote presence arriving while editing projB title must NOT close or disable input
    await fireEvent.click(screen.getByTestId('proj-title').querySelector('button')!);
    const projBTitleInput = screen.getByTestId('proj-title-input') as HTMLInputElement;
    await fireEvent.input(projBTitleInput, { target: { value: 'Beta Draft' } });
    await rerender({
      project: projB,
      editingNotice: 'Editing on another device',
    });
    expect(screen.getByTestId('proj-title-input')).toHaveValue('Beta Draft');
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();

    // Hide tab ends presence for projB; returning visible reacquires lease for projB
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    expect(ended).toEqual(['p-pres-a', 'p-pres-b']);
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
    document.dispatchEvent(new Event('visibilitychange'));
    expect(began[began.length - 1]).toEqual({ id: 'p-pres-b', field: 'title' });

    // Hard Viewer shareRole never shows Edit anyway
    await rerender({
      project: projB,
      shareRole: 'viewer',
      editingNotice: 'Alice is editing',
    });
    expect(screen.getByTestId('project-presence-banner')).toHaveTextContent('Alice is editing');
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();
    clearFieldDraft(makeDraftKey('project', 'p-pres-a', 'notes'));
    clearFieldDraft(makeDraftKey('project', 'p-pres-b', 'title'));
  });

  it('commits renamed project title on blur/Enter when remote presence arrives mid-rename and ends lease when tabbing to Markdown preview', async () => {
    const onSaveProjectTitle = vi.fn(async () => true);
    const ended: string[] = [];
    const proj = makeProject({ id: 'p-rename-pres', title: 'Old Title', notes: 'Existing notes' });

    const { rerender } = render(ProjectView, {
      props: {
        project: proj,
        tasks: [],
        plans: [],
        projects: [proj],
        areas: [],
        tags: [],
        headings: [],
        checklistItems: [],
        orderEntries: [],
        todayIso: TODAY,
        userId: 'u1',
        shareRole: 'editor',
        editingNotice: null,
        onSaveProjectTitle,
        onBeginEditing: vi.fn(),
        onEndEditing: (id) => ended.push(id),
      },
    });

    // Start renaming title -> remote presence arrives mid-rename -> blur into Markdown preview
    await fireEvent.click(screen.getByTestId('proj-title').querySelector('button')!);
    const titleInput = screen.getByTestId('proj-title-input') as HTMLInputElement;
    await fireEvent.focus(titleInput);
    await fireEvent.input(titleInput, { target: { value: 'Renamed While Remote Active' } });
    await rerender({
      project: proj,
      editingNotice: 'Alice is editing',
    });

    const notesPreview = screen.getByTestId('proj-notes-preview');
    await fireEvent.blur(titleInput, { relatedTarget: notesPreview });
    await vi.waitFor(() => {
      expect(onSaveProjectTitle).toHaveBeenCalledWith(
        'p-rename-pres',
        'Renamed While Remote Active',
      );
    });
    // Tabbing into non-editing Markdown preview must NOT keep lease alive
    expect(ended).toEqual(['p-rename-pres']);
    clearFieldDraft(makeDraftKey('project', 'p-rename-pres', 'title'));
  });

  it('passes todayIso into task rows so carried-over tasks show age pills without marking future deadlines overdue', () => {
    const project = makeProject({ id: 'p-overdue', title: 'Overdue Checks' });
    const tasks: Task[] = [
      makeTask({
        id: 't-carried-only',
        title: 'Yesterday carryover',
        parent: { project: { project_id: 'p-overdue', heading_id: null } },
      }),
      makeTask({
        id: 't-carried-future-dl',
        title: 'Carryover with future deadline',
        deadline: '2026-12-05',
        parent: { project: { project_id: 'p-overdue', heading_id: null } },
      }),
      makeTask({
        id: 't-past-dl',
        title: 'Past deadline only',
        deadline: '2026-11-25',
        parent: { project: { project_id: 'p-overdue', heading_id: null } },
      }),
      makeTask({
        id: 't-ontime',
        title: 'Scheduled today future deadline',
        deadline: '2026-12-05',
        parent: { project: { project_id: 'p-overdue', heading_id: null } },
      }),
    ];
    const plans: UserTaskPlan[] = [
      makePlan('t-carried-only', { scheduled: '2026-11-26' }),
      makePlan('t-carried-future-dl', { scheduled: '2026-11-24' }),
      makePlan('t-past-dl', { scheduled: TODAY }),
      makePlan('t-ontime', { scheduled: TODAY }),
    ];

    const { container } = render(ProjectView, {
      props: {
        project,
        tasks,
        plans,
        projects: [project],
        areas: [],
        tags: [],
        headings: [],
        checklistItems: [],
        orderEntries: [],
        todayIso: TODAY,
        userId: 'u1',
      },
    });

    const carriedRow = container.querySelector('[data-task-id="t-carried-only"]')!;
    expect(carriedRow).toHaveAttribute('data-overdue', 'true');
    expect(carriedRow).toHaveAttribute('data-carried-over', 'true');
    expect(carriedRow.querySelector('button.chk')).toHaveClass('is-overdue-amber');
    expect(screen.getByTestId('views-row-overdue-age-t-carried-only')).toHaveTextContent('1d');

    const carriedFutureDlRow = container.querySelector('[data-task-id="t-carried-future-dl"]')!;
    expect(carriedFutureDlRow).toHaveAttribute('data-overdue', 'true');
    expect(carriedFutureDlRow).toHaveAttribute('data-carried-over', 'true');
    expect(carriedFutureDlRow.querySelector('button.chk')).toHaveClass('is-overdue-amber');
    expect(screen.getByTestId('views-row-overdue-age-t-carried-future-dl')).toHaveTextContent('3d');
    expect(screen.getByTestId('views-row-deadline-t-carried-future-dl')).not.toHaveClass(
      'overdue-meta',
    );

    const pastDlRow = container.querySelector('[data-task-id="t-past-dl"]')!;
    expect(pastDlRow).toHaveAttribute('data-overdue', 'true');
    expect(pastDlRow).not.toHaveAttribute('data-carried-over');
    expect(pastDlRow.querySelector('button.chk')).toHaveClass('is-overdue-deadline');
    expect(screen.queryByTestId('views-row-overdue-age-t-past-dl')).not.toBeInTheDocument();
    expect(screen.getByTestId('views-row-deadline-t-past-dl')).toHaveClass('overdue-meta');

    const ontimeRow = container.querySelector('[data-task-id="t-ontime"]')!;
    expect(ontimeRow).not.toHaveAttribute('data-overdue');
    expect(ontimeRow).not.toHaveAttribute('data-carried-over');
    expect(screen.queryByTestId('views-row-overdue-age-t-ontime')).not.toBeInTheDocument();
    expect(screen.getByTestId('views-row-deadline-t-ontime')).not.toHaveClass('overdue-meta');
  });

  it('sorts headings by OrderContext::Project, reorders headings via drag-and-drop without triggering task Drop here, preserves grouped task order, and enforces read-only gating', async () => {
    const project = makeProject({ id: 'p-hdnd', title: 'Heading Order Project' });
    const headings: HeadingEntity[] = [
      { id: 'h-3', project_id: 'p-hdnd', title: 'Launch', archived_at: null, created_at: 300 },
      { id: 'h-1', project_id: 'p-hdnd', title: 'Discovery', archived_at: null, created_at: 100 },
      { id: 'h-2', project_id: 'p-hdnd', title: 'Build', archived_at: null, created_at: 200 },
    ];
    const tasks: Task[] = [
      makeTask({
        id: 't-d1',
        title: 'Discovery Task 1',
        parent: { project: { project_id: 'p-hdnd', heading_id: 'h-1' } },
      }),
      makeTask({
        id: 't-d2',
        title: 'Discovery Task 2',
        parent: { project: { project_id: 'p-hdnd', heading_id: 'h-1' } },
      }),
      makeTask({
        id: 't-b1',
        title: 'Build Task 1',
        parent: { project: { project_id: 'p-hdnd', heading_id: 'h-2' } },
      }),
      makeTask({
        id: 't-b2',
        title: 'Build Task 2',
        parent: { project: { project_id: 'p-hdnd', heading_id: 'h-2' } },
      }),
    ];

    const initialOrderEntries: OrderEntry[] = [
      { context: { project: 'p-hdnd' }, item_id: 'h-2', position: 'M', updated_at: 1 },
      { context: { project: 'p-hdnd' }, item_id: 'h-1', position: 'V', updated_at: 1 },
    ];

    const { client, dispatched } = makeMockEngine();
    const onMutated = vi.fn();

    const { container, rerender } = render(ProjectView, {
      props: {
        project,
        tasks,
        plans: [],
        projects: [project],
        areas: [],
        tags: [],
        headings,
        orderEntries: initialOrderEntries,
        todayIso: '2026-11-29',
        engineClient: client,
        onMutated,
      },
    });

    const getRenderedHeadingIds = () =>
      Array.from(container.querySelectorAll<HTMLElement>('.proj-heading-group')).map(
        (el) => el.dataset.headingId,
      );

    // 1. Manual OrderContext::Project order parity: h-2 ('M') < h-1 ('V') < unpositioned h-3
    expect(getRenderedHeadingIds()).toEqual(['h-2', 'h-1', 'h-3']);

    const h2Header = screen.getByTestId('project-heading-header-h-2');
    const h1Group = screen.getByTestId('project-heading-section-h-1');
    const h1Header = screen.getByTestId('project-heading-header-h-1');
    const emptyDropzone = screen
      .getByTestId('project-heading-section-h-3')
      .querySelector('[data-heading-dropzone]')!;

    expect(h2Header).toHaveAttribute('draggable', 'true');
    expect(screen.getByTestId('heading-drag-grip-h-2')).toBeInTheDocument();

    h1Header.getBoundingClientRect = () =>
      ({
        top: 200,
        bottom: 232,
        height: 32,
        left: 0,
        right: 400,
        width: 400,
        x: 0,
        y: 200,
        toJSON: () => ({}),
      }) as DOMRect;

    const store: Record<string, string> = {};
    const types: string[] = [];
    const dt = {
      get types() {
        return types;
      },
      setData: (type: string, val: string) => {
        store[type] = val;
        if (!types.includes(type)) types.push(type);
      },
      getData: (type: string) => store[type] ?? '',
      effectAllowed: 'move',
      dropEffect: 'none',
    };

    const fireHeadingDrag = (type: string, el: Element, clientY = 224) => {
      const ev = new MouseEvent(type, { bubbles: true, cancelable: true, clientY });
      Object.defineProperty(ev, 'dataTransfer', { value: dt });
      el.dispatchEvent(ev);
      return ev;
    };

    // 2. Dragging h-2 over lower half of h-1 shows .heading-drop-below and NEVER triggers "Drop here"
    fireHeadingDrag('dragstart', h2Header, 110);
    await tick();
    expect(document.body).toHaveClass('is-dragging-heading');
    expect(document.body).not.toHaveClass('is-dragging-task');
    expect(emptyDropzone).toHaveTextContent('No active tasks under this heading.');
    expect(emptyDropzone).not.toHaveClass('heading-drop-ready');

    const overEv = fireHeadingDrag('dragover', h1Group, 224);
    await tick();
    expect(overEv.defaultPrevented).toBe(true);
    expect(h1Group).toHaveClass('heading-drop-below');
    expect(h1Group).toHaveAttribute('data-heading-drop-edge', 'below');

    // 3. Dropping dispatches reorder_item in OrderContext::Project and cleans up indicators
    const dropEv = fireHeadingDrag('drop', h1Group, 224);
    await vi.waitFor(() => {
      expect(onMutated).toHaveBeenCalledTimes(1);
    });
    expect(dropEv.defaultPrevented).toBe(true);
    expect(h1Group).not.toHaveClass('heading-drop-below');
    expect(h1Group).not.toHaveAttribute('data-heading-drop-edge');
    expect(document.body).not.toHaveClass('is-dragging-heading');

    const reorderActions = dispatched.filter(
      (a): a is Extract<DomainAction, { type: 'reorder_item' }> => a.type === 'reorder_item',
    );
    expect(reorderActions.length).toBeGreaterThanOrEqual(1);
    for (const action of reorderActions) {
      expect(action.context).toEqual({ project: 'p-hdnd' });
    }
    expect(reorderActions.some((a) => a.item_id === 'h-2')).toBe(true);

    // Apply dispatched order entries and verify updated heading order + preserved grouped tasks
    const updatedOrderMap = new Map(initialOrderEntries.map((e) => [e.item_id, e]));
    for (const action of reorderActions) {
      updatedOrderMap.set(action.item_id, {
        context: action.context,
        item_id: action.item_id,
        position: action.position,
        updated_at: 2,
      });
    }
    await rerender({
      project,
      tasks,
      plans: [],
      projects: [project],
      areas: [],
      tags: [],
      headings,
      orderEntries: Array.from(updatedOrderMap.values()),
      todayIso: '2026-11-29',
      engineClient: client,
      onMutated,
    });
    expect(getRenderedHeadingIds()).toEqual(['h-1', 'h-2', 'h-3']);

    // Grouped tasks stay inside their original headings in original relative order
    const h1TaskTitles = Array.from(
      screen.getByTestId('project-heading-section-h-1').querySelectorAll('[data-task-id]'),
    ).map((el) => el.getAttribute('data-task-id'));
    const h2TaskTitles = Array.from(
      screen.getByTestId('project-heading-section-h-2').querySelectorAll('[data-task-id]'),
    ).map((el) => el.getAttribute('data-task-id'));
    expect(h1TaskTitles).toEqual(['t-d1', 't-d2']);
    expect(h2TaskTitles).toEqual(['t-b1', 't-b2']);

    // 4. Read-only (Viewer) disables draggable, hides grip, and ignores dragstart/dragover/drop
    dispatched.length = 0;
    await rerender({
      project,
      tasks,
      plans: [],
      projects: [project],
      areas: [],
      tags: [],
      headings,
      orderEntries: Array.from(updatedOrderMap.values()),
      todayIso: '2026-11-29',
      engineClient: client,
      onMutated,
      shareRole: 'viewer',
    });
    const viewerHeader = screen.getByTestId('project-heading-header-h-1');
    const viewerTargetGroup = screen.getByTestId('project-heading-section-h-2');
    expect(viewerHeader).toHaveAttribute('draggable', 'false');
    expect(screen.queryByTestId('heading-drag-grip-h-1')).not.toBeInTheDocument();

    const viewerStart = fireHeadingDrag('dragstart', viewerHeader, 110);
    expect(viewerStart.defaultPrevented).toBe(true);
    const viewerOver = fireHeadingDrag('dragover', viewerTargetGroup, 224);
    expect(viewerOver.defaultPrevented).toBe(false);
    expect(viewerTargetGroup).not.toHaveClass('heading-drop-below');
    fireHeadingDrag('drop', viewerTargetGroup, 224);
    await tick();
    expect(dispatched).toHaveLength(0);
  });

  it('blocks heading dragstart on .proj-sec-head when pointerdown or mousedown originated on .archive-heading-btn', async () => {
    const project = makeProject({ id: 'p-hdnd-guard', title: 'Guard Project' });
    const headings: HeadingEntity[] = [
      { id: 'h-1', project_id: 'p-hdnd-guard', title: 'Discovery', archived_at: null, created_at: 100 },
      { id: 'h-2', project_id: 'p-hdnd-guard', title: 'Build', archived_at: null, created_at: 200 },
    ];
    const { client, dispatched } = makeMockEngine();

    render(ProjectView, {
      props: {
        project,
        tasks: [],
        plans: [],
        projects: [project],
        areas: [],
        tags: [],
        headings,
        orderEntries: [],
        todayIso: TODAY,
        engineClient: client,
      },
    });

    const h1Header = screen.getByTestId('project-heading-header-h-1');
    const h1ArchiveBtn = screen.getByTestId('archive-heading-h-1');
    const h1Grip = screen.getByTestId('heading-drag-grip-h-1');

    const makeDragEvent = (type: string) => {
      const store: Record<string, string> = {};
      const types: string[] = [];
      const dt = {
        get types() {
          return types;
        },
        setData: (t: string, val: string) => {
          store[t] = val;
          if (!types.includes(t)) types.push(t);
        },
        getData: (t: string) => store[t] ?? '',
        effectAllowed: 'move',
        dropEffect: 'none',
      };
      const ev = new MouseEvent(type, { bubbles: true, cancelable: true });
      Object.defineProperty(ev, 'dataTransfer', { value: dt });
      return ev;
    };

    // Real browsers fire dragstart with event.target === .proj-sec-head (draggable ancestor)
    // even when pointerdown originated on .archive-heading-btn.
    h1ArchiveBtn.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
    const blockedAfterPointerDown = makeDragEvent('dragstart');
    h1Header.dispatchEvent(blockedAfterPointerDown);
    await tick();

    expect(blockedAfterPointerDown.defaultPrevented).toBe(true);
    expect(document.body).not.toHaveClass('is-dragging-heading');
    expect(dispatched).toHaveLength(0);

    // mousedown on .archive-heading-btn also blocks subsequent dragstart on .proj-sec-head
    h1ArchiveBtn.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
    const blockedAfterMouseDown = makeDragEvent('dragstart');
    h1Header.dispatchEvent(blockedAfterMouseDown);
    await tick();

    expect(blockedAfterMouseDown.defaultPrevented).toBe(true);
    expect(document.body).not.toHaveClass('is-dragging-heading');

    // Pointer release clears guard; subsequent drag from grip/header succeeds cleanly
    h1ArchiveBtn.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
    window.dispatchEvent(new MouseEvent('pointerup', { bubbles: true }));
    h1Grip.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
    const allowedDrag = makeDragEvent('dragstart');
    h1Header.dispatchEvent(allowedDrag);
    await tick();

    expect(allowedDrag.defaultPrevented).toBe(false);
    expect(document.body).toHaveClass('is-dragging-heading');

    h1Header.dispatchEvent(makeDragEvent('dragend'));
    await tick();
    expect(document.body).not.toHaveClass('is-dragging-heading');
  });

  it('contains open, completed, canceled, and someday tasks inside Archived headings (N), excludes them from unheaded/later/effort, registers atomic undo, and hides Unarchive for viewers', async () => {
    const project = makeProject({ id: 'p-arch', title: 'Archive Containment' });
    const initialHeadings: HeadingEntity[] = [
      { id: 'h-keep', project_id: 'p-arch', title: 'Active Phase', archived_at: null, created_at: 100 },
      { id: 'h-old', project_id: 'p-arch', title: 'Legacy Phase', archived_at: null, created_at: 200 },
    ];
    const tasks: Task[] = [
      makeTask({
        id: 't-unheaded',
        title: 'Unheaded open',
        effort_minutes: 15,
        parent: { project: { project_id: 'p-arch', heading_id: null } },
      }),
      makeTask({
        id: 't-keep',
        title: 'Active heading open',
        effort_minutes: 20,
        parent: { project: { project_id: 'p-arch', heading_id: 'h-keep' } },
      }),
      makeTask({
        id: 't-arch-open',
        title: 'Legacy open task',
        effort_minutes: 45,
        parent: { project: { project_id: 'p-arch', heading_id: 'h-old' } },
      }),
      makeTask({
        id: 't-arch-done',
        title: 'Legacy completed task',
        lifecycle: { status: 'completed', at: 500 },
        parent: { project: { project_id: 'p-arch', heading_id: 'h-old' } },
      }),
      makeTask({
        id: 't-arch-canceled',
        title: 'Legacy canceled task',
        lifecycle: { status: 'canceled', at: 600 },
        parent: { project: { project_id: 'p-arch', heading_id: 'h-old' } },
      }),
      makeTask({
        id: 't-arch-later',
        title: 'Legacy someday task',
        effort_minutes: 30,
        parent: { project: { project_id: 'p-arch', heading_id: 'h-old' } },
      }),
    ];
    const plans: UserTaskPlan[] = [
      {
        user_id: 'u1',
        task_id: 't-arch-later',
        planning: 'someday',
        evening_intent: false,
        today_order: null,
        updated_at: 1,
      },
    ];

    const { client, dispatched } = makeMockEngine();
    const pushedUndo: UndoEntry[] = [];
    const onUndoEntry = vi.fn();
    const onMutated = vi.fn();

    const { rerender } = render(ProjectView, {
      props: {
        project,
        tasks,
        plans,
        projects: [project],
        areas: [],
        tags: [],
        headings: initialHeadings,
        todayIso: TODAY,
        userId: 'u1',
        engineClient: client,
        onMutated,
        onPushUndo: (entry) => pushedUndo.push(entry),
        onUndoEntry,
      },
    });

    // Before archive: effort includes legacy open + legacy someday (15 + 20 + 45 + 30 = 1h 50m)
    expect(screen.getByTestId('proj-effort-sum')).toHaveTextContent('1h 50m');
    expect(screen.queryByTestId('project-archived-headings-section')).not.toBeInTheDocument();

    // Archive h-old -> dispatches archive_heading and registers single atomic undo entry
    await fireEvent.click(screen.getByTestId('archive-heading-h-old'));
    await waitFor(() =>
      expect(dispatched).toContainEqual({
        type: 'archive_heading',
        heading_id: 'h-old',
      }),
    );
    expect(pushedUndo).toEqual([
      {
        label: 'archive heading "Legacy Phase"',
        inverseActions: [{ type: 'unarchive_heading', heading_id: 'h-old' }],
      },
    ]);
    expect(toast.current?.text).toBe('Archived heading "Legacy Phase"');
    expect(toast.current?.action?.label).toBe('Undo');
    toast.current?.action?.onClick();
    expect(onUndoEntry).toHaveBeenCalledTimes(1);
    expect(onUndoEntry).toHaveBeenCalledWith(pushedUndo[0]);
    toast.dismiss();

    // Simulate snapshot update with h-old archived
    const archivedHeadingsState: HeadingEntity[] = [
      initialHeadings[0]!,
      { ...initialHeadings[1]!, archived_at: 999 },
    ];
    await rerender({
      project,
      tasks,
      plans,
      projects: [project],
      areas: [],
      tags: [],
      headings: archivedHeadingsState,
      todayIso: TODAY,
      userId: 'u1',
      engineClient: client,
      onMutated,
      onPushUndo: (entry) => pushedUndo.push(entry),
      onUndoEntry,
    });

    // Active heading stays; archived heading disappears; NO archived tasks spill into unheaded or Later
    expect(screen.getByTestId('project-heading-section-h-keep')).toBeInTheDocument();
    expect(screen.queryByTestId('project-heading-section-h-old')).not.toBeInTheDocument();
    const unheadedList = screen.getByTestId('project-unheaded-list');
    expect(unheadedList).toHaveTextContent('Unheaded open');
    expect(unheadedList).not.toHaveTextContent('Legacy open task');
    expect(unheadedList).not.toHaveTextContent('Legacy completed task');
    expect(unheadedList).not.toHaveTextContent('Legacy canceled task');
    expect(unheadedList).not.toHaveTextContent('Legacy someday task');
    expect(screen.queryByTestId('project-later-section')).not.toBeInTheDocument();

    // Effort sum excludes archived-heading tasks (15 + 20 = 35m)
    expect(screen.getByTestId('proj-effort-sum')).toHaveTextContent('35m');

    // Collapsible "Archived headings (1)" section is collapsed by default
    const toggleBtn = screen.getByTestId('toggle-archived-headings');
    expect(toggleBtn).toHaveTextContent('Archived headings (1)');
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByTestId('project-archived-headings-list')).not.toBeInTheDocument();

    // Expand -> renders archived heading, task count, all 4 contained tasks, and Unarchive button
    await fireEvent.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByTestId('archived-heading-title-h-old')).toHaveTextContent('Legacy Phase');
    expect(screen.getByTestId('archived-heading-count-h-old')).toHaveTextContent('4 tasks');
    expect(screen.getByTestId('archived-heading-task-t-arch-open')).toHaveTextContent('Legacy open task');
    expect(screen.getByTestId('archived-heading-task-t-arch-done')).toHaveTextContent('Legacy completed task');
    expect(screen.getByTestId('archived-heading-task-t-arch-canceled')).toHaveTextContent('Legacy canceled task');
    expect(screen.getByTestId('archived-heading-task-t-arch-later')).toHaveTextContent('Legacy someday task');

    // Click Unarchive -> dispatches unarchive_heading and pushes inverse archive_heading undo
    dispatched.length = 0;
    pushedUndo.length = 0;
    await fireEvent.click(screen.getByTestId('unarchive-heading-h-old'));
    await waitFor(() =>
      expect(dispatched).toContainEqual({
        type: 'unarchive_heading',
        heading_id: 'h-old',
      }),
    );
    expect(pushedUndo).toEqual([
      {
        label: 'unarchive heading "Legacy Phase"',
        inverseActions: [{ type: 'archive_heading', heading_id: 'h-old' }],
      },
    ]);

    // Viewer role hides Unarchive button while still allowing inspection of archived headings
    await rerender({
      project,
      tasks,
      plans,
      projects: [project],
      areas: [],
      tags: [],
      headings: archivedHeadingsState,
      todayIso: TODAY,
      userId: 'u1',
      engineClient: client,
      shareRole: 'viewer',
    });
    expect(screen.getByTestId('archived-heading-section-h-old')).toBeInTheDocument();
    expect(screen.queryByTestId('unarchive-heading-h-old')).not.toBeInTheDocument();
  });

  it('excludes trashed and logged tasks from archived-heading-tasks-* while keeping logged tasks in Logged disclosure, and binds toast Undo to the specific heading entry', async () => {
    const project = makeProject({ id: 'p-arch-edge', title: 'Archive Edge Cases' });
    const headings: HeadingEntity[] = [
      { id: 'h-active', project_id: 'p-arch-edge', title: 'Current', archived_at: null, created_at: 100 },
      { id: 'h-arch', project_id: 'p-arch-edge', title: 'Archived Phase', archived_at: 500, created_at: 200 },
    ];
    const tasks: Task[] = [
      makeTask({
        id: 't-arch-open',
        title: 'Still archived open',
        parent: { project: { project_id: 'p-arch-edge', heading_id: 'h-arch' } },
      }),
      makeTask({
        id: 't-arch-trashed',
        title: 'Trashed archived task',
        trashed_at: 700,
        parent: { project: { project_id: 'p-arch-edge', heading_id: 'h-arch' } },
      }),
      makeTask({
        id: 't-arch-logged',
        title: 'Logged archived task',
        lifecycle: { status: 'completed', at: 600 },
        logged_at: 650,
        parent: { project: { project_id: 'p-arch-edge', heading_id: 'h-arch' } },
      }),
    ];

    const { client, dispatched } = makeMockEngine();
    const undoStack = new TaskUndoStack();

    render(ProjectView, {
      props: {
        project,
        tasks,
        plans: [],
        projects: [project],
        areas: [],
        tags: [],
        headings,
        todayIso: TODAY,
        userId: 'u1',
        engineClient: client,
        onPushUndo: (entry) => undoStack.push(entry),
        onUndoEntry: async (entry) => {
          await undoStack.undoEntry(client, entry);
        },
      },
    });

    // (a) Expand archived headings: only the unlogged non-trashed task is listed under archived-heading-tasks-h-arch
    await fireEvent.click(screen.getByTestId('toggle-archived-headings'));
    const archivedTasksEl = screen.getByTestId('archived-heading-tasks-h-arch');
    expect(screen.getByTestId('archived-heading-count-h-arch')).toHaveTextContent('1 task');
    expect(archivedTasksEl).toHaveTextContent('Still archived open');
    expect(archivedTasksEl).not.toHaveTextContent('Trashed archived task');
    expect(archivedTasksEl).not.toHaveTextContent('Logged archived task');

    // Logged task under archived heading stays in project Logged disclosure with shared icon/chevron parity
    const loggedToggle = screen.getByTestId('toggle-logged');
    expect(loggedToggle).toHaveTextContent('Logged items (1)');
    expect(loggedToggle.textContent).not.toMatch(/[▸▾]/);
    await fireEvent.click(loggedToggle);
    expect(loggedToggle).toHaveTextContent('Logged items (1)');
    const loggedList = screen.getByTestId('project-logged-list');
    expect(loggedList).toHaveTextContent('Logged archived task');
    expect(loggedList).not.toHaveTextContent('Trashed archived task');

    // (b) Archive h-active, then push an unrelated newer undo entry before clicking toast Undo
    await fireEvent.click(screen.getByTestId('archive-heading-h-active'));
    await waitFor(() =>
      expect(dispatched).toContainEqual({ type: 'archive_heading', heading_id: 'h-active' }),
    );
    const newerEntry: UndoEntry = {
      label: 'edit unrelated task',
      inverseActions: [
        {
          type: 'update_task_content',
          task_id: 't-other',
          title: 'Before edit',
          notes: '',
          assignee_id: 'unchanged',
          source_url: 'unchanged',
        },
      ],
    };
    undoStack.push(newerEntry);

    dispatched.length = 0;
    const undoToastClick = toast.current?.action?.onClick;
    expect(undoToastClick).toBeTypeOf('function');
    undoToastClick?.();

    // Toast Undo dispatches ONLY unarchive_heading for h-active, NOT newerEntry
    await waitFor(() =>
      expect(dispatched).toEqual([{ type: 'unarchive_heading', heading_id: 'h-active' }]),
    );
    expect(undoStack.peek()).toBe(newerEntry);

    // Clicking the same toast Undo again is a no-op (prevents double-undo)
    dispatched.length = 0;
    undoToastClick?.();
    await tick();
    expect(dispatched).toEqual([]);
    expect(undoStack.peek()).toBe(newerEntry);
    toast.dismiss();
  });

  it('omits duplicate creation controls and opens inline heading creator via addHeadingSignal repeatedly without getting stuck', async () => {
    const project = makeProject({ id: 'p-polish', title: 'Polished Launch' });
    const headings: HeadingEntity[] = [
      { id: 'h-design', project_id: 'p-polish', title: 'Design', archived_at: null },
    ];
    const { client, dispatched } = makeMockEngine();
    const onAddHeadingHandled = vi.fn();

    const baseProps = {
      project,
      tasks: [] as Task[],
      plans: [] as UserTaskPlan[],
      projects: [project],
      areas: [] as Area[],
      tags: [] as TagEntity[],
      headings,
      todayIso: TODAY,
      userId: 'u1',
      engineClient: client,
      onAddHeadingHandled,
    };

    const { rerender } = render(ProjectView, {
      props: {
        ...baseProps,
        addHeadingSignal: 0,
      },
    });

    // No duplicate header + Heading pill, inline + New To-Do, or per-heading + button
    expect(screen.queryByTestId('proj-add-heading-inline')).not.toBeInTheDocument();
    expect(screen.queryByTestId('project-inline-create-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('project-inline-composer')).not.toBeInTheDocument();
    expect(screen.queryByTestId('heading-add-task-h-design')).not.toBeInTheDocument();
    expect(screen.queryByTestId('inline-heading-form')).not.toBeInTheDocument();

    // Triggering addHeadingSignal (mobile MobileViewOptionsSheet / Shift+Cmd+N) opens & focuses inline heading creator
    await rerender({ ...baseProps, addHeadingSignal: 1 });
    const input1 = screen.getByTestId('inline-heading-input') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(input1));
    expect(onAddHeadingHandled).toHaveBeenCalledTimes(1);

    // Caller resets signal to 0; user cancels; re-triggering signal to 1 reopens cleanly
    await rerender({ ...baseProps, addHeadingSignal: 0 });
    await fireEvent.click(screen.getByTestId('inline-heading-cancel'));
    expect(screen.queryByTestId('inline-heading-form')).not.toBeInTheDocument();

    await rerender({ ...baseProps, addHeadingSignal: 1 });
    const input2 = screen.getByTestId('inline-heading-input') as HTMLInputElement;
    await waitFor(() => expect(document.activeElement).toBe(input2));
    expect(onAddHeadingHandled).toHaveBeenCalledTimes(2);

    await fireEvent.input(input2, { target: { value: 'Mobile Section' } });
    await fireEvent.submit(screen.getByTestId('inline-heading-form'));
    expect(
      dispatched.some(
        (a) =>
          (a as unknown as { type: string; title?: string }).type === 'create_heading' &&
          (a as unknown as { title?: string }).title === 'Mobile Section',
      ),
    ).toBe(true);

    // Viewer read-only mode ignores addHeadingSignal
    await rerender({ ...baseProps, addHeadingSignal: 0, shareRole: 'viewer' });
    await rerender({ ...baseProps, addHeadingSignal: 1, shareRole: 'viewer' });
    expect(screen.queryByTestId('inline-heading-form')).not.toBeInTheDocument();
  });

  it('gives Logged items (N) and Archived headings (N) matching chevron/icon disclosures and renders compact archive-box icon button on active headings', async () => {
    const project = makeProject({ id: 'p-parity', title: 'Parity Check' });
    const headings: HeadingEntity[] = [
      { id: 'h-open', project_id: 'p-parity', title: 'Execution', archived_at: null },
      { id: 'h-done', project_id: 'p-parity', title: 'Legacy', archived_at: 1000 },
    ];
    const tasks: Task[] = [
      makeTask({
        id: 't-logged-1',
        title: 'Shipped feature',
        parent: { project: { project_id: 'p-parity', heading_id: null } },
        lifecycle: { status: 'completed', at: 500 },
        logged_at: 600,
      }),
      makeTask({
        id: 't-logged-2',
        title: 'Retired flag',
        parent: { project: { project_id: 'p-parity', heading_id: null } },
        lifecycle: { status: 'canceled', at: 700 },
        logged_at: 800,
      }),
    ];
    const { client } = makeMockEngine();

    render(ProjectView, {
      props: {
        project,
        tasks,
        plans: [],
        projects: [project],
        areas: [],
        tags: [],
        headings,
        todayIso: TODAY,
        userId: 'u1',
        engineClient: client,
      },
    });

    // Logged items (2) and Archived headings (1) share icon-disclosure-btn + rotating SVG chevron + monochrome Icon SVG
    const loggedBtn = screen.getByTestId('toggle-logged');
    const archivedBtn = screen.getByTestId('toggle-archived-headings');

    expect(loggedBtn).toHaveClass('disclosure-btn', 'icon-disclosure-btn');
    expect(archivedBtn).toHaveClass('disclosure-btn', 'icon-disclosure-btn');
    expect(loggedBtn).toHaveTextContent('Logged items (2)');
    expect(loggedBtn.textContent).not.toMatch(/[▸▾]/);
    expect(archivedBtn).toHaveTextContent('Archived headings (1)');

    const loggedChevron = loggedBtn.querySelector('svg.disclosure-chevron');
    const archivedChevron = archivedBtn.querySelector('svg.disclosure-chevron');
    expect(loggedChevron).not.toBeNull();
    expect(archivedChevron).not.toBeNull();
    expect(loggedChevron).not.toHaveClass('is-open');
    expect(loggedBtn.querySelectorAll('svg')).toHaveLength(2);
    expect(archivedBtn.querySelectorAll('svg')).toHaveLength(2);

    await fireEvent.click(loggedBtn);
    expect(loggedBtn).toHaveAttribute('aria-expanded', 'true');
    expect(loggedBtn).toHaveTextContent('Logged items (2)');
    expect(loggedChevron).toHaveClass('is-open');
    expect(screen.getByTestId('project-logged-list')).toHaveTextContent('Shipped feature');

    // Compact monochrome archive-box icon button on active heading
    const archiveBtn = screen.getByTestId('archive-heading-h-open');
    expect(archiveBtn).toHaveAttribute('title', 'Archive heading');
    expect(archiveBtn).toHaveAttribute('aria-label', 'Archive heading Execution');
    expect(archiveBtn).toHaveAttribute('data-archive-heading', 'h-open');
    expect(archiveBtn).toHaveAttribute('data-no-drag', 'true');
    expect(archiveBtn.textContent?.trim()).toBe('');
    expect(archiveBtn.querySelector('svg')).not.toBeNull();
  });

  it('renders compact undo/trash icons on archived headings, trashes empty/logged-only headings immediately with Undo, supports inline Keep tasks / Trash all / Cancel + Escape on non-empty headings, and hides actions for viewers', async () => {
    const project = makeProject({ id: 'p-htrash', title: 'Heading Trash Flow' });
    const otherProject = makeProject({ id: 'p-other', title: 'Other Project' });
    const headings: HeadingEntity[] = [
      {
        id: 'h-empty',
        project_id: 'p-htrash',
        title: 'Logged Only',
        archived_at: 1000,
        trashed_at: null,
        created_at: 100,
      },
      {
        id: 'h-nonempty',
        project_id: 'p-htrash',
        title: 'Open Phase',
        archived_at: 1100,
        trashed_at: null,
        created_at: 200,
      },
      {
        id: 'h-already-trashed',
        project_id: 'p-htrash',
        title: 'Already Trashed',
        archived_at: 1200,
        trashed_at: 1500,
        created_at: 300,
      },
    ];
    const tasks: Task[] = [
      makeTask({
        id: 't-logged-under-empty',
        title: 'Logged task only',
        lifecycle: { status: 'completed', at: 500 },
        logged_at: 600,
        parent: { project: { project_id: 'p-htrash', heading_id: 'h-empty' } },
      }),
      makeTask({
        id: 't-closed-under-empty',
        title: 'Unlogged completed task',
        lifecycle: { status: 'completed', at: 550 },
        logged_at: null,
        parent: { project: { project_id: 'p-htrash', heading_id: 'h-empty' } },
      }),
      makeTask({
        id: 't-open-1',
        title: 'Open task 1',
        parent: { project: { project_id: 'p-htrash', heading_id: 'h-nonempty' } },
      }),
      makeTask({
        id: 't-open-2',
        title: 'Open task 2',
        parent: { project: { project_id: 'p-htrash', heading_id: 'h-nonempty' } },
      }),
    ];

    const { client, dispatched } = makeMockEngine();
    const pushedUndo: UndoEntry[] = [];
    const onUndoEntry = vi.fn();
    const onMutated = vi.fn();

    const baseProps = {
      project,
      tasks,
      plans: [] as UserTaskPlan[],
      projects: [project, otherProject],
      areas: [] as Area[],
      tags: [] as TagEntity[],
      headings,
      todayIso: TODAY,
      userId: 'u1',
      engineClient: client,
      onMutated,
      onPushUndo: (entry: UndoEntry) => pushedUndo.push(entry),
      onUndoEntry,
    };

    const { rerender } = render(ProjectView, { props: baseProps });

    // Trashed heading is excluded from Archived headings (N)
    const toggleBtn = screen.getByTestId('toggle-archived-headings');
    expect(toggleBtn).toHaveTextContent('Archived headings (2)');
    await fireEvent.click(toggleBtn);
    expect(screen.queryByTestId('archived-heading-section-h-already-trashed')).not.toBeInTheDocument();

    // Compact monochrome undo + trash icon buttons (zero visible text "Unarchive" button)
    const unarchiveEmptyBtn = screen.getByTestId('unarchive-heading-h-empty');
    const trashEmptyBtn = screen.getByTestId('trash-heading-h-empty');
    expect(unarchiveEmptyBtn).toHaveAttribute('title', 'Unarchive heading');
    expect(unarchiveEmptyBtn).toHaveAttribute('aria-label', 'Unarchive heading Logged Only');
    expect(unarchiveEmptyBtn.textContent?.trim()).toBe('');
    expect(unarchiveEmptyBtn.querySelector('svg')).not.toBeNull();
    expect(trashEmptyBtn).toHaveAttribute('title', 'Move heading to Trash');
    expect(trashEmptyBtn).toHaveAttribute('aria-label', 'Move heading Logged Only to Trash');
    expect(trashEmptyBtn.textContent?.trim()).toBe('');
    expect(trashEmptyBtn.querySelector('svg')).not.toBeNull();

    // 1. Empty open-task archived heading (has logged + unlogged completed tasks, 0 open) trashes immediately + Undo toast
    await fireEvent.click(trashEmptyBtn);
    expect(screen.queryByTestId('trash-heading-choices-h-empty')).not.toBeInTheDocument();
    expect(document.querySelector('dialog')).toBeNull();
    await waitFor(() =>
      expect(dispatched).toContainEqual({
        type: 'trash_heading',
        heading_id: 'h-empty',
        trash_open_tasks: false,
      }),
    );
    expect(pushedUndo[0]).toEqual({
      label: 'trash heading "Logged Only"',
      inverseActions: [{ type: 'restore_heading', heading_id: 'h-empty' }],
    });
    expect(toast.current?.text).toBe('Moved heading "Logged Only" to Trash');
    expect(toast.current?.action?.label).toBe('Undo');
    toast.current?.action?.onClick();
    expect(onUndoEntry).toHaveBeenCalledWith(pushedUndo[0]);
    toast.dismiss();

    // 2. Non-empty archived heading opens 3 inline choices (zero modal dialogs); Cancel & Escape dismiss cleanly
    dispatched.length = 0;
    pushedUndo.length = 0;
    await fireEvent.click(screen.getByTestId('trash-heading-h-nonempty'));
    expect(document.querySelector('dialog')).toBeNull();
    expect(screen.getByTestId('trash-heading-choices-h-nonempty')).toBeInTheDocument();
    expect(screen.getByTestId('trash-heading-keep-h-nonempty')).toHaveTextContent('Keep tasks');
    expect(screen.getByTestId('trash-heading-all-h-nonempty')).toHaveTextContent('Trash all');
    expect(screen.getByTestId('trash-heading-cancel-h-nonempty')).toHaveTextContent('Cancel');
    expect(dispatched).toHaveLength(0);

    await fireEvent.click(screen.getByTestId('trash-heading-cancel-h-nonempty'));
    expect(screen.queryByTestId('trash-heading-choices-h-nonempty')).not.toBeInTheDocument();

    // Open again and dismiss via Escape key
    await fireEvent.click(screen.getByTestId('trash-heading-h-nonempty'));
    expect(screen.getByTestId('trash-heading-choices-h-nonempty')).toBeInTheDocument();
    await fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByTestId('trash-heading-choices-h-nonempty')).not.toBeInTheDocument();

    // 3. Keep tasks -> dispatches trash_heading(trash_open_tasks: false) + Undo restores heading & reattaches tasks
    await fireEvent.click(screen.getByTestId('trash-heading-h-nonempty'));
    await fireEvent.click(screen.getByTestId('trash-heading-keep-h-nonempty'));
    await waitFor(() =>
      expect(dispatched).toContainEqual({
        type: 'trash_heading',
        heading_id: 'h-nonempty',
        trash_open_tasks: false,
      }),
    );
    expect(pushedUndo[0]?.inverseActions).toEqual([
      { type: 'restore_heading', heading_id: 'h-nonempty' },
      {
        type: 'move_task',
        task_id: 't-open-1',
        parent: { project: { project_id: 'p-htrash', heading_id: 'h-nonempty' } },
        processing: 'processed',
      },
      {
        type: 'move_task',
        task_id: 't-open-2',
        parent: { project: { project_id: 'p-htrash', heading_id: 'h-nonempty' } },
        processing: 'processed',
      },
    ]);
    expect(toast.current?.text).toBe('Moved heading "Open Phase" to Trash (2 tasks kept)');
    toast.dismiss();

    // 4. Trash all -> dispatches trash_heading(trash_open_tasks: true) + atomic restore_heading Undo
    dispatched.length = 0;
    pushedUndo.length = 0;
    await fireEvent.click(screen.getByTestId('trash-heading-h-nonempty'));
    await fireEvent.click(screen.getByTestId('trash-heading-all-h-nonempty'));
    await waitFor(() =>
      expect(dispatched).toContainEqual({
        type: 'trash_heading',
        heading_id: 'h-nonempty',
        trash_open_tasks: true,
      }),
    );
    expect(pushedUndo[0]).toEqual({
      label: 'trash heading "Open Phase"',
      inverseActions: [{ type: 'restore_heading', heading_id: 'h-nonempty' }],
    });
    expect(toast.current?.text).toBe('Moved heading "Open Phase" and 2 tasks to Trash');
    toast.dismiss();

    // 5. Viewer read-only role hides both undo and trash icon buttons
    await rerender({ ...baseProps, shareRole: 'viewer' });
    expect(screen.getByTestId('archived-heading-section-h-nonempty')).toBeInTheDocument();
    expect(screen.queryByTestId('unarchive-heading-h-nonempty')).not.toBeInTheDocument();
    expect(screen.queryByTestId('trash-heading-h-nonempty')).not.toBeInTheDocument();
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
