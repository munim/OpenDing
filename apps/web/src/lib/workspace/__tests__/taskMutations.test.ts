import { afterEach, describe, expect, it, vi } from 'vitest';
import { createFakeEngineClient } from '../../../test-utils/fakeEngine';
import type { Project, Snapshot, Task, TaskParent } from '../../engine/client';
import { syncRuntime } from '../../sync/runtime.svelte';
import { createWorkspaceContext } from '../context';
import type { TaskMutations } from '../taskMutations';
import { mutationFixture, today } from './mutationFixture';

const project: Project = {
  id: 'project', title: 'Project', notes: '', area_id: 'area', planning: 'active', evening_intent: false,
  deadline: null, lifecycle: { status: 'open' }, logged_at: null, trashed_at: null, tag_ids: [],
  created_by: 'owner', updated_by: 'owner', created_at: 1, updated_at: 1,
};
const area = {
  id: 'area', name: 'Area', tag_ids: [], created_by: 'owner', updated_by: 'owner', created_at: 1, updated_at: 1,
};
const projectParent = (headingId: string | null = null): TaskParent => ({
  project: { project_id: project.id, heading_id: headingId },
});
function task(id: string, patch: Partial<Task> = {}): Task {
  return {
    id, title: id, notes: '', processing: 'processed', parent: null, deadline: null, effort_minutes: null,
    lifecycle: { status: 'open' }, logged_at: null, trashed_at: null, assignee_id: null,
    created_by: 'owner', updated_by: 'owner', completed_by: null, repeat_occurrence: null,
    source_url: null, tag_ids: [], created_at: 1, updated_at: 1, ...patch,
  };
}

async function setup(seed: Partial<Snapshot>) {
  const options = mutationFixture();
  const { workspace, mutations } = createWorkspaceContext(options);
  const engine = createFakeEngineClient(seed);
  await workspace.onEngineReady(engine);
  return { ...options, workspace, mutations, engine, actions: () => engine.dispatchCalls.map(({ action }) => action) };
}

function seedAreaViewer(sharing: ReturnType<typeof mutationFixture>['sharing']) {
  sharing.seedMembers('area', 'area', [{
    user_id: 'fake-user', role: 'viewer', email: null, username: null, display_name: null,
    inherited_from_area: null, granted_by: 'owner', created_at: 1, updated_at: 1,
  }]);
}

const viewerToast = 'Read-only (Viewer) — shared items cannot be modified';

describe('workspace mutations', () => {
  it('immediately logs completion, clears the editing task and only its selection, and runs its specific toast Undo', async () => {
    const { actions, mutations, notify, state, selection, cancelEditingTask } = await setup({
      tasks: [task('done'), task('other', { deadline: '2026-12-09' })],
    });
    state.editingTaskId = 'done';
    selection.selectAll(['done', 'other']);
    await mutations.handleToggleComplete('done');
    expect(actions()).toEqual([
      { type: 'complete_task', task_id: 'done', completed_by: 'fake-user' },
      { type: 'log_completed', task_ids: ['done'], project_ids: [] },
    ]);
    expect(cancelEditingTask).toHaveBeenCalledOnce();
    expect(selection.ids).toEqual(['other']);
    const undoCompletion = notify.mock.lastCall?.[1]?.action;
    expect(undoCompletion?.label).toBe('Undo');

    await mutations.handleEditorSelectDeadline('other', null);
    undoCompletion?.onClick();
    await vi.waitFor(() => expect(notify).toHaveBeenLastCalledWith('Undid complete "done"'));
    expect(actions().at(-1)).toEqual({ type: 'reopen_task', task_id: 'done' });
    expect(mutations.canUndo).toBe(true);
    await mutations.handleUndo();
    expect(actions().at(-1)).toEqual({ type: 'assign_deadline', task_id: 'other', deadline: '2026-12-09' });
    expect(mutations.canUndo).toBe(false);
  });

  it('keeps logging separate from cancellation and leaves rows selected in Logbook', async () => {
    const { actions, mutations, state, selection, cancelEditingTask } = await setup({ tasks: [task('a')] });
    state.editingTaskId = 'a';
    selection.selectOnly('a');
    state.logMode = 'manual';
    await mutations.handleEditorToggleCancel('a');
    expect(actions()).toEqual([{ type: 'cancel_task', task_id: 'a' }]);
    expect(cancelEditingTask).not.toHaveBeenCalled();

    state.route = { kind: 'logbook' };
    await mutations.handleMobileCompleteAndLog('a');
    expect(actions().slice(1)).toEqual([
      { type: 'complete_task', task_id: 'a', completed_by: 'fake-user' },
      { type: 'log_completed', task_ids: ['a'], project_ids: [] },
    ]);
    expect(cancelEditingTask).not.toHaveBeenCalled();
    expect(selection.ids).toEqual(['a']);
  });

  it('honors inherited viewer restrictions for editor, project, desktop batch and mobile batch commands', async () => {
    const { actions, mutations, state, selection, sharing, notify, exitMobileSelectMode, cancelEditingTask } = await setup({
      projects: [project], areas: [area], tasks: [task('viewer', { parent: projectParent() }), task('editable')],
    });
    seedAreaViewer(sharing);
    state.route = { kind: 'project', id: 'project' };
    expect(mutations.activeRouteReadOnly).toBe(true);
    expect(mutations.isTaskReadOnly('viewer')).toBe(true);
    expect(await mutations.handleSaveProjectTitle('project', 'Blocked')).toBe(false);
    await mutations.handleEditorSelectDeadline('viewer', today);
    await mutations.handleEditorMoveTask('editable', projectParent(), 'processed');
    await mutations.handleMobileProjectAction('duplicate');
    expect(actions()).toEqual([]);
    expect(notify).toHaveBeenLastCalledWith(viewerToast);

    selection.selectAll(['viewer', 'editable']);
    state.editingTaskId = 'editable';
    await mutations.handleBatchDone();
    expect(actions()).toEqual([
      { type: 'complete_task', task_id: 'editable', completed_by: 'fake-user' },
      { type: 'log_completed', task_ids: ['editable'], project_ids: [] },
    ]);
    expect(selection.ids).toEqual([]);
    expect(cancelEditingTask).toHaveBeenCalledOnce();
    state.mobileSelectedIds = ['editable', 'viewer'];
    await mutations.handleMobileBatchTrash();
    expect(actions().at(-1)).toEqual({ type: 'trash_task', task_id: 'editable' });
    expect(actions()).toHaveLength(3);
    expect(exitMobileSelectMode).toHaveBeenCalledOnce();
  });

  it('keeps viewer Inbox processing untouched during personal scheduling outside mobile batch actions', async () => {
    const { mutations, state, selection, sharing, actions, notify, exitMobileSelectMode } = await setup({
      areas: [area], tasks: [task('viewer', { parent: { area: 'area' }, processing: 'inbox' })],
    });
    seedAreaViewer(sharing);
    selection.selectOnly('viewer');
    const plan = {
      type: 'assign_personal_plan', task_id: 'viewer', user_id: 'fake-user',
      planning: { scheduled: today }, evening_intent: true, today_order: 'unchanged',
    };
    await mutations.handleBatchWhen({ scheduled: today }, true);
    expect(actions()).toEqual([plan]);
    await mutations.handleUndo();
    expect(actions().at(-1)).toEqual({ ...plan, planning: 'active', evening_intent: false });
    await mutations.handleMobileSwipeSchedule('viewer', { scheduled: today }, true);
    expect(actions().slice(2)).toEqual([plan]);
    state.mobileSelectedIds = ['viewer'];
    await mutations.handleMobileBatchWhen({ scheduled: today }, true);
    expect(actions()).toHaveLength(3);
    expect(notify).toHaveBeenLastCalledWith(viewerToast);
    expect(exitMobileSelectMode).not.toHaveBeenCalled();
  });

  it('trashes a mobile project and its tasks before navigating, and restores both on Undo', async () => {
    const { mutations, state, workspace, notify, navigateTo } = await setup({
      projects: [project], tasks: [task('child', { parent: projectParent() }), task('other')],
    });
    state.route = { kind: 'project', id: project.id };
    navigateTo.mockImplementationOnce(() => {
      expect(workspace.snapshot.projectById[project.id].trashed_at).toEqual(expect.any(Number));
      expect(workspace.snapshot.allTasks.find(({ id }) => id === 'child')?.trashed_at).toEqual(expect.any(Number));
      expect(workspace.snapshot.allTasks.find(({ id }) => id === 'other')?.trashed_at).toBeNull();
    });
    await mutations.handleMobileProjectAction('trash-project');
    expect(navigateTo).toHaveBeenCalledWith({ kind: 'today' });
    expect(notify).toHaveBeenLastCalledWith('Moved "Project" to Trash', expect.any(Object));
    const undo = notify.mock.lastCall?.[1]?.action;
    expect(undo?.label).toBe('Undo');
    undo?.onClick();
    await vi.waitFor(() => {
      expect(workspace.snapshot.projectById[project.id].trashed_at).toBeNull();
      expect(workspace.snapshot.allTasks.find(({ id }) => id === 'child')?.trashed_at).toBeNull();
    });
  });

  it('does not navigate on a rejected or read-only mobile project trash', async () => {
    const { mutations, state, engine, sharing, notify, navigateTo } = await setup({
      projects: [project], areas: [area],
    });
    state.route = { kind: 'project', id: project.id };
    const imported = vi.spyOn(engine, 'importJson').mockRejectedValueOnce(new Error('offline'));
    await mutations.handleMobileProjectAction('trash-project');
    expect(notify).toHaveBeenLastCalledWith('Action failed: offline');
    seedAreaViewer(sharing);
    await mutations.handleMobileProjectAction('trash-project');
    expect(notify).toHaveBeenLastCalledWith(viewerToast);
    expect(imported).toHaveBeenCalledOnce();
    expect(navigateTo).not.toHaveBeenCalled();
  });

  it.each(['editor', 'mobile batch', 'desktop batch'] as const)('refreshes a partial %s Create & Move without claiming success', async (source) => {
    const { mutations, state, selection, workspace, engine, actions, notify, exitMobileSelectMode } = await setup({ tasks: [task('a')] });
    const refresh = vi.spyOn(workspace, 'refreshSnapshot');
    const dispatch = engine.dispatch;
    vi.spyOn(engine, 'dispatch')
      .mockImplementationOnce(dispatch)
      .mockRejectedValueOnce(new Error('offline'));
    state.mobileSelectedIds = ['a'];
    selection.selectOnly('a');
    if (source === 'editor') await mutations.handleEditorCreateProjectAndMove('a', 'New project');
    else if (source === 'mobile batch') await mutations.handleMobileBatchCreateProjectAndMove('New project');
    else await mutations.handleBatchCreateProjectAndMove('New project');
    expect(notify.mock.calls.map(([message]) => message)).toEqual([
      source === 'mobile batch' ? 'Batch move failed: offline' : 'Move failed: offline',
    ]);
    expect(refresh).toHaveBeenCalledTimes(2); // Engine notification plus explicit partial-create refresh.
    expect(actions()).toMatchObject([{ type: 'create_project', title: 'New project' }]);
    expect(exitMobileSelectMode).not.toHaveBeenCalled();
    expect(mutations.canUndo).toBe(false);
  });

  it('does not create a desktop project without an existing writable, non-trashed task to move', async () => {
    const { mutations, selection, sharing, actions } = await setup({
      areas: [area], tasks: [task('viewer', { parent: { area: 'area' } }), task('trashed', { trashed_at: 1 })],
    });
    seedAreaViewer(sharing);
    selection.selectAll(['viewer', 'trashed', 'missing']);
    await mutations.handleBatchCreateProjectAndMove('New project');
    expect(actions()).toEqual([]);
  });

  it('moves only still-writable and non-trashed tasks from the original desktop selection', async () => {
    const { mutations, selection, sharing, actions, engine, workspace, notify } = await setup({
      areas: [area], tasks: [task('a'), task('b', { parent: { area: 'area' } }), task('c'), task('d')],
    });
    selection.selectAll(['a', 'b', 'c']);
    const dispatch = engine.dispatch;
    vi.spyOn(engine, 'dispatch').mockImplementationOnce(async (...args) => {
      const created = await dispatch(...args);
      const snapshot = JSON.parse(await engine.exportJson()) as Snapshot;
      snapshot.tasks.find((t) => t.id === 'c')!.trashed_at = 1;
      await engine.importJson(JSON.stringify(snapshot));
      await workspace.refreshSnapshot();
      seedAreaViewer(sharing);
      selection.selectOnly('d');
      return created;
    });

    await mutations.handleBatchCreateProjectAndMove('New project');
    expect(actions()).toMatchObject([
      { type: 'create_project', title: 'New project' },
      { type: 'move_task', task_id: 'a', processing: 'processed' },
    ]);
    expect(notify).toHaveBeenLastCalledWith('Moved 1 item');
  });

  it.each(['create_project', 'move_task'] as const)('does not carry desktop Create & Move across a workspace switch during %s', async (switchOn) => {
    const { mutations, workspace, selection, actions, engine, notify } = await setup({ tasks: [task('a')] });
    const replacement = createFakeEngineClient({ tasks: [task('a')] });
    selection.selectOnly('a');
    const dispatch = engine.dispatch;
    vi.spyOn(engine, 'dispatch').mockImplementation(async (action, options) => {
      const result = await dispatch(action, options);
      if (action.type === switchOn) await workspace.onEngineReady(replacement);
      return result;
    });

    await mutations.handleBatchCreateProjectAndMove('New project');
    expect(actions().map((action) => action.type)).toEqual(
      switchOn === 'create_project' ? ['create_project'] : ['create_project', 'move_task'],
    );
    expect(replacement.dispatchCalls).toEqual([]);
    expect(mutations.canUndo).toBe(false);
    expect(notify).not.toHaveBeenCalled();
  });

  it.each(['editor', 'batch'] as const)('reports %s Create & Move success after the task moves and can undo the move', async (source) => {
    const { mutations, actions, state, notify, exitMobileSelectMode } = await setup({ tasks: [task('a', { processing: 'inbox' })] });
    if (source === 'editor') await mutations.handleEditorCreateProjectAndMove('a', ' New project ');
    else {
      state.mobileSelectedIds = ['a'];
      await mutations.handleMobileBatchCreateProjectAndMove(' New project ');
    }
    const created = actions()[0];
    expect(created).toMatchObject({ type: 'create_project', title: 'New project' });
    if (created?.type !== 'create_project') throw new Error('Expected project creation before move');
    expect(actions()[1]).toEqual({
      type: 'move_task', task_id: 'a',
      parent: { project: { project_id: created.project_id, heading_id: null } },
      processing: 'processed',
    });
    if (source === 'editor') {
      expect(notify).toHaveBeenLastCalledWith('Created "New project" and moved task');
    } else {
      expect(notify).toHaveBeenLastCalledWith('Moved 1 task', expect.any(Object));
      expect(exitMobileSelectMode).toHaveBeenCalledOnce();
    }
    await mutations.handleUndo();
    expect(actions()[2]).toEqual({ type: 'move_task', task_id: 'a', parent: null, processing: 'inbox' });
  });

  it.each([
    ['when', (m: TaskMutations) => m.handleMobileBatchWhen('someday', false), 'Scheduled 1 task',
      { type: 'assign_personal_plan', task_id: 'a', planning: 'someday' },
      { type: 'assign_personal_plan', task_id: 'a', planning: 'active' }],
    ['move', (m: TaskMutations) => m.handleMobileBatchMove(null, 'inbox'), 'Moved 1 task',
      { type: 'move_task', task_id: 'a', processing: 'inbox' },
      { type: 'move_task', task_id: 'a', processing: 'processed' }],
    ['trash', (m: TaskMutations) => m.handleMobileBatchTrash(), 'Moved 1 task to Trash',
      { type: 'trash_task', task_id: 'a' }, { type: 'restore_task', task_id: 'a' }],
  ] as const)('uses affected editable tasks and a single toast Undo for mobile batch %s', async (_name, run, label, action, inverse) => {
    const { mutations, state, sharing, actions, notify, exitMobileSelectMode } = await setup({
      areas: [area], tasks: [task('a'), task('viewer', { parent: { area: 'area' } })],
    });
    seedAreaViewer(sharing);
    state.mobileSelectedIds = ['a', 'missing', 'viewer'];
    await run(mutations);
    expect(actions()).toMatchObject([action]);
    expect(exitMobileSelectMode).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenLastCalledWith(label, expect.any(Object));
    const undo = notify.mock.lastCall?.[1]?.action;
    expect(undo?.label).toBe('Undo');
    undo?.onClick();
    await vi.waitFor(() => expect(actions()).toMatchObject([action, inverse]));
    expect(mutations.canUndo).toBe(false);
  });

  it('only reports swipe and date/row drop success when the engine performs the action', async () => {
    const { mutations, state, engine, notify, resolveRowDropOrder } = await setup({ tasks: [task('a'), task('b')] });
    state.route = { kind: 'today' };
    resolveRowDropOrder.mockReturnValue(['b', 'a']);
    const dispatch = vi.spyOn(engine, 'dispatch');
    dispatch.mockRejectedValueOnce(new Error('offline'));
    await mutations.handleMobileSwipeSchedule('a', { scheduled: today }, false);
    dispatch.mockRejectedValueOnce(new Error('offline'));
    await mutations.handleMobileTouchDrop('a', { kind: 'date', dateIso: today });
    dispatch.mockRejectedValueOnce(new Error('offline'));
    const drop = { kind: 'row', taskId: 'b', position: 'before' } as const;
    await mutations.handleMobileTouchDrop('a', drop);
    expect(notify.mock.calls.map(([message]) => message)).toEqual([
      'Schedule failed: offline', 'Schedule failed: offline', 'Reorder failed: offline',
    ]);
    await mutations.handleMobileSwipeSchedule('a', { scheduled: today }, false);
    await mutations.handleMobileTouchDrop('a', { kind: 'date', dateIso: today });
    await mutations.handleMobileTouchDrop('a', drop);
    expect(notify.mock.calls.slice(3).map(([message]) => message)).toEqual([
      'Scheduled "a"', `Scheduled for ${today}`, 'Reordered task',
    ]);
  });

  it('does not report success for a blocked row drop or a stale date drop', async () => {
    const { mutations, state, sharing, actions, notify } = await setup({
      projects: [project], areas: [area],
      tasks: [task('a', { parent: projectParent() }), task('b', { parent: projectParent() })],
    });
    seedAreaViewer(sharing);
    state.route = { kind: 'project', id: project.id };
    await mutations.handleMobileTouchDrop('a', { kind: 'row', taskId: 'b', position: 'before' });
    await mutations.handleMobileTouchDrop('missing', { kind: 'date', dateIso: today });
    expect(notify.mock.calls).toEqual([[viewerToast]]);
    expect(actions()).toEqual([]);
  });

  it('offers one Undo on a successful mobile batch Evening move and preserves selection otherwise', async () => {
    const { mutations, state, actions, engine, notify, exitMobileSelectMode } = await setup({ tasks: [task('a'), task('b')] });
    vi.spyOn(engine, 'dispatch').mockRejectedValueOnce(new Error('offline'));
    state.mobileSelectedIds = ['a'];
    await mutations.handleMobileBatchEvening();
    expect(notify).toHaveBeenLastCalledWith('Move failed: offline');
    state.mobileSelectedIds = ['missing'];
    await mutations.handleMobileBatchEvening();
    expect(notify).toHaveBeenCalledTimes(1);
    expect(exitMobileSelectMode).not.toHaveBeenCalled();
    state.mobileSelectedIds = ['a', 'b'];
    await mutations.handleMobileBatchEvening();
    expect(exitMobileSelectMode).toHaveBeenCalledOnce();
    expect(notify).toHaveBeenCalledTimes(2);
    expect(notify).toHaveBeenLastCalledWith('Moved 2 items to This Evening', expect.any(Object));
    const undo = notify.mock.lastCall?.[1]?.action;
    expect(undo?.label).toBe('Undo');
    undo?.onClick();
    await vi.waitFor(() => expect(mutations.canUndo).toBe(false));
    expect(actions()).toMatchObject([
      { type: 'assign_personal_plan', task_id: 'a', planning: { scheduled: today }, evening_intent: true },
      { type: 'assign_personal_plan', task_id: 'b', planning: { scheduled: today }, evening_intent: true },
      { type: 'assign_personal_plan', task_id: 'b', planning: 'active', evening_intent: false },
      { type: 'assign_personal_plan', task_id: 'a', planning: 'active', evening_intent: false },
    ]);
  });

  it('uses the rendered mobile sibling order for cross-heading drops and undoes rank before parent', async () => {
    const { mutations, actions, state, resolveRowDropOrder } = await setup({
      projects: [project],
      tasks: [task('dragged', { parent: projectParent('old') }), task('target', { parent: projectParent('next') })],
      order_entries: [
        { item_id: 'target', context: { heading: 'next' }, position: 'a', updated_at: 1 },
        { item_id: 'dragged', context: { heading: 'next' }, position: 'b', updated_at: 1 },
      ],
    });
    state.route = { kind: 'project', id: 'project' };
    resolveRowDropOrder.mockReturnValue(['target']);
    await mutations.handleMobileTouchDrop('dragged', { kind: 'row', taskId: 'target', position: 'before' });
    expect(resolveRowDropOrder).toHaveBeenCalledWith('target');
    expect(actions()).toEqual([
      { type: 'move_task', task_id: 'dragged', parent: projectParent('next'), processing: 'processed' },
      { type: 'reorder_item', context: { heading: 'next' }, item_id: 'dragged', position: expect.any(String) },
    ]);
    const rank = actions()[1];
    expect(rank?.type === 'reorder_item' && rank.position < 'a').toBe(true);
    await mutations.handleUndo();
    expect(actions().slice(2)).toEqual([
      { type: 'reorder_item', context: { heading: 'next' }, item_id: 'dragged', position: 'b' },
      { type: 'move_task', task_id: 'dragged', parent: projectParent('old'), processing: 'processed' },
    ]);
  });

  it('creates areas and projects through the same engine, then invokes shell navigation', async () => {
    const { actions, mutations, openArea, openProject, cancelEditingTask } = await setup({ areas: [area] });
    await mutations.handleCreateArea({ name: 'New area' });
    await mutations.handleCreateProject({ title: 'New project', areaId: 'area' });
    expect(actions()).toEqual([
      { type: 'create_area', area_id: expect.any(String), name: 'New area', tag_ids: [] },
      {
        type: 'create_project', project_id: expect.any(String), title: 'New project', notes: '',
        area_id: 'area', planning: 'active', deadline: null, tag_ids: [],
      },
    ]);
    expect(openArea).toHaveBeenCalledWith(expect.any(String));
    expect(openProject).toHaveBeenCalledWith(expect.any(String));
    expect(cancelEditingTask).toHaveBeenCalledTimes(2);
  });
});

describe('Tag Manager deletion', () => {
  const tags = [
    { id: 'keep', name: 'Keep', parent_id: null, shortcut_slot: null },
    { id: 'remove', name: 'Remove', parent_id: 'keep', shortcut_slot: null },
    { id: 'child', name: 'Child', parent_id: 'remove', shortcut_slot: 3 },
  ];
  const deleteAction = { type: 'delete_tag', tag_id: 'remove' };

  afterEach(() => vi.restoreAllMocks());

  it.each([
    [false, 'Deleted #Remove (tasks preserved)'],
    [true, 'Tag deletion for #Remove is not confirmed by the server. Sync requires a server that supports tag deletion.'],
  ])('dispatches once without snapshot I/O (remote configured: %s)', async (remoteConfigured, message) => {
    const { engine, mutations, actions, workspace, notify } = await setup({
      tags,
      tasks: [task('a', { tag_ids: ['remove', 'keep'] })],
      projects: [{ ...project, tag_ids: ['remove'] }],
      areas: [{ ...area, tag_ids: ['remove'] }],
    });
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    vi.spyOn(syncRuntime, 'remoteConfigured', 'get').mockReturnValue(remoteConfigured);
    const dispatch = engine.dispatch.bind(engine);
    vi.spyOn(engine, 'dispatch').mockImplementationOnce(async (...args) => {
      const result = await dispatch(...args);
      result.entity_deltas.deleted_entities.push({ kind: 'tag', id: 'remove' });
      return result;
    });
    // Isolate command I/O from the normal subscriber's read-model refresh.
    const refresh = vi.spyOn(workspace, 'refreshSnapshot').mockResolvedValue();
    const exported = vi.spyOn(engine, 'exportJson');
    const imported = vi.spyOn(engine, 'importJson');

    await mutations.handleTagManagerDelete('remove');

    expect(actions()).toEqual([deleteAction]);
    expect(refresh).toHaveBeenCalledOnce(); // Commit subscriber only.
    expect(exported).not.toHaveBeenCalled();
    expect(imported).not.toHaveBeenCalled();
    expect(notify.mock.calls).toEqual([[message]]);
  });

  it('does not dispatch when confirmation is cancelled', async () => {
    const { mutations, actions, notify } = await setup({ tags });
    const confirm = vi.spyOn(window, 'confirm').mockReturnValue(false);
    await mutations.handleTagManagerDelete('remove');
    expect(confirm).toHaveBeenCalledWith('Delete #Remove? Tasks, projects, and areas will be kept.');
    expect(actions()).toEqual([]);
    expect(notify).not.toHaveBeenCalled();
  });

  it('blocks deletion when the tag is linked to a read-only task', async () => {
    const { mutations, actions, sharing, notify } = await setup({
      tags, areas: [area], projects: [project],
      tasks: [task('viewer', { parent: projectParent(), tag_ids: ['remove'] })],
    });
    seedAreaViewer(sharing);
    const confirm = vi.spyOn(window, 'confirm');
    await mutations.handleTagManagerDelete('remove');
    expect(confirm).not.toHaveBeenCalled();
    expect(actions()).toEqual([]);
    expect(notify.mock.calls).toEqual([[viewerToast]]);
  });

  it('warns without claiming success when dispatch rejects', async () => {
    const { engine, mutations, notify } = await setup({ tags });
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    const dispatch = vi.spyOn(engine, 'dispatch').mockRejectedValueOnce(new Error('permission denied'));
    await mutations.handleTagManagerDelete('remove');
    expect(dispatch.mock.calls).toEqual([[deleteAction]]);
    expect(notify.mock.calls).toEqual([['Delete tag failed: permission denied']]);
  });

  it('does not announce success when the engine reports no deletion', async () => {
    const { mutations, actions, notify } = await setup({ tags });
    vi.spyOn(window, 'confirm').mockReturnValue(true);
    await mutations.handleTagManagerDelete('remove');
    expect(actions()).toEqual([deleteAction]);
    expect(notify.mock.calls).toEqual([['Tag #Remove was not deleted']]);
  });
});
