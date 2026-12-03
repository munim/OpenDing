import { flushSync } from 'svelte';
import { render } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { computeProjectProgress } from '../../../features/views/model';
import { createFakeEngineClient } from '../../../test-utils/fakeEngine';
import { createEmptySnapshot, type EngineEvent, type EntityDeltas, type Project, type Task, type UserTaskPlan } from '../../engine/client';
import { createWorkspaceContext, WorkspaceStore } from '..';
import { mutationFixture } from './mutationFixture';
import WorkspaceProbe from './WorkspaceProbe.svelte';

const project: Project = {
  id: 'project',
  title: 'Project',
  notes: '',
  area_id: 'area',
  planning: 'active',
  deadline: null,
  evening_intent: false,
  lifecycle: { status: 'open' },
  logged_at: null,
  trashed_at: null,
  tag_ids: ['inherited'],
  created_by: 'fixture',
  updated_by: 'fixture',
  created_at: 0,
  updated_at: 0,
};

function task(id: string, patch: Partial<Task> = {}): Task {
  return {
    id,
    title: id,
    notes: '',
    processing: 'processed',
    parent: { project: { project_id: project.id, heading_id: null } },
    deadline: null,
    effort_minutes: null,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    assignee_id: null,
    created_by: 'fixture',
    updated_by: 'fixture',
    completed_by: null,
    repeat_occurrence: null,
    source_url: null,
    tag_ids: ['direct'],
    created_at: 0,
    updated_at: 0,
    ...patch,
  };
}

function plan(userId: string, evening: boolean): UserTaskPlan {
  return {
    user_id: userId,
    task_id: 'open',
    planning: 'active',
    evening_intent: evening,
    today_order: null,
    updated_at: 0,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe('WorkspaceStore', () => {
  it('preserves task order and the distinct mobile open-count, progress, and Direct Tag rules', async () => {
    const tasks = [
      task('other', { parent: { area: 'area' } }),
      task('open', { created_at: -1, tag_ids: ['direct', 'direct'] }),
      task('logged-open', { logged_at: 1 }),
      task('trashed', { trashed_at: 1, tag_ids: ['trashed-only'] }),
      task('done', { lifecycle: { status: 'completed', at: 1 }, logged_at: 1 }),
      task('canceled', { lifecycle: { status: 'canceled', at: 1 } }),
      task('archived', { parent: { project: { project_id: project.id, heading_id: 'archived' } } }),
    ];
    const client = createFakeEngineClient({
      tasks,
      projects: [project],
      areas: [{ id: 'area', name: 'Area', tag_ids: ['inherited'], created_by: '', updated_by: '', created_at: 0, updated_at: 0 }],
      headings: [{ id: 'archived', project_id: project.id, title: 'Archived', archived_at: 1 }],
      tags: [{ id: 'direct', name: 'Direct' }, { id: 'inherited', name: 'Inherited' }],
    });
    const store = new WorkspaceStore();
    await store.onEngineReady(client);

    const snapshot = store.snapshot;
    const projectTasks = snapshot.tasksByProject.get(project.id) ?? [];
    expect(projectTasks.map(({ id }) => id)).toEqual([
      'open', 'archived', 'canceled', 'done', 'logged-open', 'trashed',
    ]);
    expect(snapshot.projectById[project.id]).toBe(snapshot.allProjects[0]);
    expect(snapshot.areaById.area).toBe(snapshot.allAreas[0]);
    expect(snapshot.activeAllTasks.map(({ id }) => id)).not.toContain('archived');
    expect(snapshot.openCountByProject.get(project.id)).toBe(1);
    expect(computeProjectProgress(project.id, projectTasks, snapshot.archivedHeadingIds)).toEqual({
      completed: 1, open: 2, total: 3, ratio: 1 / 3,
    });
    expect([...snapshot.tagCountById]).toEqual([['direct', 6]]);
    expect(store.snapshot.tasksByProject).toBe(snapshot.tasksByProject);

    await client.importJson(await createFakeEngineClient({ tasks: [task('other', { parent: null })] }).exportJson());
    await store.refreshSnapshot();
    expect(store.snapshot.tasksByProject.size).toBe(0);
    expect(store.snapshot.openCountByProject.size).toBe(0);
    expect(store.snapshot.tagCountById.get('direct')).toBe(1);
  });

  it('indexes checklist order, visible reminders and plans scoped to the effective user', async () => {
    const client = createFakeEngineClient({
      user_task_plans: [plan('fake-user', false), plan('other-user', true)],
      checklist_items: [
        { id: 'early', task_id: 'open', text: 'First', created_at: 1 },
        { id: 'ordered', task_id: 'open', text: 'Ordered', created_at: 2 },
        { id: 'different', task_id: 'other', text: 'Other' },
      ],
      order_entries: [
        { context: { checklist: 'open' }, item_id: 'ordered', position: 'a', updated_at: 0 },
        { context: { checklist: 'other' }, item_id: 'early', position: '0', updated_at: 0 },
      ],
      reminders: [
        { id: 'active', task_id: 'open', time: '09:00' },
        { id: 'dismissed', task_id: 'open', time: '10:00', state: { status: 'dismissed' } },
      ],
    });
    const query = vi.spyOn(client, 'queryView');
    const store = new WorkspaceStore();
    await store.onEngineReady(client);
    expect(store.snapshot.checklistByTask.open.map(({ id }) => id)).toEqual(['ordered', 'early']);
    expect(store.snapshot.reminderByTask.get('open')?.id).toBe('active');
    expect(store.planByTask.get('open')?.evening_intent).toBe(false);
    await store.onAuthUserChanged('other-user');
    expect(store.planByTask.get('open')?.evening_intent).toBe(true);
    expect(query).toHaveBeenLastCalledWith(expect.objectContaining({ user_id: 'other-user' }));
    await store.onAuthUserChanged('other-user');
    expect(query).toHaveBeenCalledTimes(2);
    await store.onAuthUserChanged(null);
    expect(store.planByTask.get('open')?.evening_intent).toBe(false);
    expect(query).toHaveBeenLastCalledWith(expect.objectContaining({ user_id: 'fake-user' }));
  });

  it('publishes the browser preview without an export, then refreshes on engine events', async () => {
    const client = createFakeEngineClient({ tasks: [task('preview', { processing: 'inbox' })] });
    const store = new WorkspaceStore();
    const preview = JSON.parse(await client.exportJson());
    const exportJson = vi.spyOn(client, 'exportJson');
    store.hydratePreview(preview, 'fake-user');
    expect(store.initialHydrated).toBe(true);
    expect(store.engineReady).toBe(false);
    const index = store.snapshot.tasksByProject;
    await store.onEngineReady(client);
    expect(store.engineClient).toBe(client);
    expect(store.engineReady).toBe(true);
    expect(store.engineCounts.inbox).toBe(1);
    expect(store.snapshot.tasksByProject).toBe(index);
    expect(exportJson).not.toHaveBeenCalled();

    const next = await createFakeEngineClient({ tasks: [task('fresh')] }).exportJson();
    await client.importJson(next);
    await vi.waitFor(() => expect(store.snapshot.allTasks[0]?.id).toBe('fresh'));
    expect(store.engineCounts.inbox).toBe(0);
    expect(exportJson).toHaveBeenCalledTimes(1);
  });

  it('discards an invalidated boot read and serializes the latest identity and snapshot read', async () => {
    const client = createFakeEngineClient({ tasks: [task('stale', { processing: 'inbox' })] });
    const staleView = await client.queryView({ view: 'all', today: '2026-12-02' });
    const preview = JSON.parse(await client.exportJson());
    const started = deferred<void>();
    const pending = deferred<typeof staleView>();
    const latestStarted = deferred<void>();
    const latest = deferred<void>();
    const queryView = client.queryView.bind(client);
    const query = vi.spyOn(client, 'queryView')
      .mockImplementationOnce(() => {
        started.resolve();
        return pending.promise;
      })
      .mockImplementationOnce(async (input) => {
        latestStarted.resolve();
        await latest.promise;
        return queryView(input);
      });
    const exportJson = vi.spyOn(client, 'exportJson');
    const store = new WorkspaceStore();
    store.hydratePreview(preview, 'fake-user');
    const ready = store.onEngineReady(client);
    await started.promise;
    await client.importJson(await createFakeEngineClient({ tasks: [task('new')] }).exportJson());
    const update = store.onAuthUserChanged('new-user');
    expect(query).toHaveBeenCalledTimes(1);
    expect(exportJson).not.toHaveBeenCalled();
    expect(store.engineReady).toBe(false);
    pending.resolve(staleView);
    await latestStarted.promise;
    expect(store.engineReady).toBe(false);
    expect(store.engineCounts.inbox).toBe(0);
    expect(store.snapshot.allTasks[0]?.id).toBe('stale');
    latest.resolve();
    await Promise.all([update, ready]);
    expect(query).toHaveBeenCalledTimes(2);
    expect(query).toHaveBeenLastCalledWith(expect.objectContaining({ user_id: 'new-user' }));
    expect(exportJson).toHaveBeenCalledTimes(1);
    expect(store.snapshot.allTasks.map(({ id }) => id)).toEqual(['new']);
    expect(store.engineCounts.inbox).toBe(0);
  });

  it('discards late counts without undoing synchronous delta patches or re-exporting', async () => {
    const fake = createFakeEngineClient();
    const result = await fake.dispatch({ type: 'complete_task', task_id: 'open', completed_by: 'fake-user' });
    const stale = await fake.queryView({ view: 'all' });
    const queryView = vi.fn(fake.queryView);
    const exportJson = vi.fn(fake.exportJson);
    let notify!: (event: EngineEvent) => void;
    const client = { ...fake, queryView, exportJson, subscribe(listener: typeof notify) {
      notify = listener;
      return () => {};
    } };
    const context = createWorkspaceContext(mutationFixture());
    const { workspace: store } = context;
    const { getByTestId } = render(WorkspaceProbe, { stores: context });
    const ready = deferred<typeof stale>();
    queryView.mockReturnValueOnce(ready.promise);
    store.hydratePreview(createEmptySnapshot(), 'fake-user');
    const initial = store.onEngineReady(client);
    await vi.waitFor(() => expect(queryView).toHaveBeenCalledOnce());

    const upsert = (row: Task, revision: number) => notify({
      type: 'mutation_committed', result, revision, deltas: {
        ...result.entity_deltas, upserted_entities: [{ kind: 'task', id: row.id, data: { ...row } }],
      },
    });
    upsert(task('open', { processing: 'inbox' }), 10);
    expect(store.snapshot.allTasks[0]?.processing).toBe('inbox');
    flushSync();
    expect(getByTestId('workspace-probe')).toHaveTextContent('1:closed:false');
    upsert(task('open', { title: 'Newest', lifecycle: { status: 'completed', at: 1 } }), 11);
    expect(store.snapshot.allTasks[0]?.title).toBe('Newest');
    flushSync();
    expect(getByTestId('workspace-probe')).toHaveTextContent('0:closed:false');

    queryView.mockResolvedValueOnce({ ...stale, counts: { ...stale.counts, today: 1 } });
    const explicit = store.refreshSnapshot();
    ready.resolve({ ...stale, counts: { ...stale.counts, inbox: 5 } });
    await Promise.all([initial, explicit]);
    expect(queryView).toHaveBeenCalledTimes(2);
    expect(store.engineCounts).toMatchObject({ inbox: 0, today: 1 });
    expect(store.snapshot.allTasks[0]?.title).toBe('Newest');
    expect(store.engineReady).toBe(true);
    expect(exportJson).not.toHaveBeenCalled();
  });

  it('keeps waiting for a full baseline across unsupported deltas, revision gaps, and real replacements', async () => {
    const fake = createFakeEngineClient({ tasks: [task('original')] });
    const result = await fake.dispatch({ type: 'complete_task', task_id: 'open', completed_by: 'fake-user' });
    const empty = await createFakeEngineClient().exportJson();
    const summary = await createFakeEngineClient().importJson(empty);
    let notify!: (event: EngineEvent) => void;
    const exportJson = vi.fn(fake.exportJson);
    const client = { ...fake, exportJson, subscribe(listener: typeof notify) {
      notify = listener;
      return () => {};
    } };
    const store = new WorkspaceStore();
    await store.onEngineReady(client);
    const unsupported: EntityDeltas & { version: number } = { ...result.entity_deltas, version: 2 };
    const stale = deferred<string>();
    exportJson.mockReturnValueOnce(stale.promise).mockResolvedValueOnce(empty);
    notify({ type: 'mutation_committed', result, revision: 1, deltas: unsupported });
    await vi.waitFor(() => expect(exportJson).toHaveBeenCalledTimes(2));
    notify({ type: 'mutation_committed', result, revision: 2, deltas: result.entity_deltas });
    notify({ type: 'snapshot_imported', summary });
    stale.resolve(JSON.stringify({ ...createEmptySnapshot(), tasks: [task('stale')] }));
    await store.refreshSnapshot();
    expect(exportJson).toHaveBeenCalledTimes(3);
    expect(store.snapshot.allTasks).toEqual([]);

    notify({ type: 'mutation_committed', result, revision: 3, deltas: result.entity_deltas });
    await store.refreshSnapshot();
    expect(exportJson).toHaveBeenCalledTimes(3);
    notify({ type: 'mutation_committed', result, revision: 5, deltas: result.entity_deltas });
    await store.refreshSnapshot();
    expect(exportJson).toHaveBeenCalledTimes(4);
    expect(store.snapshot.allTasks[0]?.id).toBe('original');

    // Two actual replacements may have identical summaries. The second still refreshes.
    exportJson.mockResolvedValueOnce(empty);
    notify({ type: 'snapshot_imported', summary });
    await store.refreshSnapshot();
    notify({ type: 'snapshot_imported', summary });
    await store.refreshSnapshot();
    expect(exportJson).toHaveBeenCalledTimes(6);
    expect(store.snapshot.allTasks[0]?.id).toBe('original');
  });

  it('exposes a failed boot, then ignores pending reads and events after teardown', async () => {
    const client = createFakeEngineClient({ tasks: [task('stale')] });
    const query = vi.spyOn(client, 'queryView').mockRejectedValueOnce(new Error('Engine unavailable'));
    const store = new WorkspaceStore();
    await expect(store.onEngineReady(client)).rejects.toThrow('Engine unavailable');
    expect(store.engineError).toBe('Engine unavailable');
    expect(store.initialHydrated).toBe(false);
    expect(store.engineReady).toBe(false);

    const started = deferred<void>();
    const pending = deferred<Awaited<ReturnType<typeof client.queryView>>>();
    query.mockImplementationOnce(() => {
      started.resolve();
      return pending.promise;
    });
    const refresh = store.refreshSnapshot();
    await started.promise;
    store.detachEngine();
    pending.reject(new Error('Obsolete request'));
    await expect(refresh).resolves.toBeUndefined();
    await client.init();
    await store.refreshSnapshot();
    expect(query).toHaveBeenCalledTimes(2);
    expect(store.engineError).toBeNull();
    expect(store.engineReady).toBe(false);
    expect(store.snapshot.allTasks).toEqual([]);
  });
});

it('reacts to store updates through typed context without mounting App', async () => {
  const context = createWorkspaceContext(mutationFixture());
  const another = createWorkspaceContext(mutationFixture());
  const { getByTestId } = render(WorkspaceProbe, { stores: context });
  const status = getByTestId('workspace-probe');
  expect(status.textContent?.trim()).toBe('0:closed:false');

  await context.workspace.onEngineReady(createFakeEngineClient({ tasks: [task('open')] }));
  context.modals.openModal({ kind: 'quick-find', initialQuery: 'Agenda' });
  flushSync();
  expect(status.textContent?.trim()).toBe('1:Agenda:false');

  await context.mutations.handleSaveTaskContent('open', { title: 'Edited' });
  flushSync();
  expect(status.textContent?.trim()).toBe('1:Agenda:true');
  expect(another.mutations.canUndo).toBe(false);
  await context.mutations.handleUndo();
  flushSync();
  expect(status.textContent?.trim()).toBe('1:Agenda:false');
  expect(another.workspace.snapshot.allTasks).toEqual([]);
  expect(another.modals.isOpen('quick-find')).toBe(false);
});
