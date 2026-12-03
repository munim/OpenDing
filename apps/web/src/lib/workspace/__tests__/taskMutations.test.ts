import { describe, expect, it, vi } from 'vitest';
import { createFakeEngineClient } from '../../../test-utils/fakeEngine';
import type { Project, Snapshot, Task, TaskParent } from '../../engine/client';
import { createWorkspaceContext } from '../context';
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

  it('keeps viewer Inbox processing untouched during personal scheduling on desktop and mobile', async () => {
    const { mutations, state, selection, sharing, actions } = await setup({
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
    state.mobileSelectedIds = ['viewer'];
    await mutations.handleMobileBatchWhen({ scheduled: today }, true);
    expect(actions().slice(2)).toEqual([plan]);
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

  it('preserves the base wire for tag deletion, including detach and child reparent actions', async () => {
    const { engine, mutations, actions, workspace } = await setup({
      tasks: [task('a', { tag_ids: ['remove', 'keep'] })],
      projects: [{ ...project, tag_ids: ['remove'] }],
      areas: [{ ...area, tag_ids: ['remove'] }],
      tags: [
        { id: 'keep', name: 'Keep', parent_id: null, shortcut_slot: null },
        { id: 'remove', name: 'Remove', parent_id: 'keep', shortcut_slot: null },
        { id: 'child', name: 'Child', parent_id: 'remove', shortcut_slot: 3 },
      ],
    });
    const imported = vi.spyOn(engine, 'importJson');
    await mutations.handleTagManagerDelete('remove');
    expect(actions()).toEqual([
      { type: 'set_item_tags', target: { task: 'a' }, tag_ids: ['keep'] },
      { type: 'set_item_tags', target: { project: 'project' }, tag_ids: [] },
      { type: 'set_item_tags', target: { area: 'area' }, tag_ids: [] },
      { type: 'upsert_tag', tag_id: 'child', name: 'Child', parent_id: 'keep', shortcut_slot: 3 },
    ]);
    // The fake records dispatches without a reducer, but does apply the legacy snapshot import.
    expect(imported).toHaveBeenCalledOnce();
    expect(workspace.snapshot.allTags.map(({ id }) => id)).toEqual(['keep', 'child']);
    expect(workspace.snapshot.allTasks.map(({ id }) => id)).toEqual(['a']);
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
