import { describe, expect, it, vi } from 'vitest';
import {
  createEmptySnapshot,
  type DispatchOptions,
  type DomainAction,
  type EngineClient,
  type EngineEvent,
  type Task,
} from '../../lib/engine/client';
import { createFakeEngineClient } from '../fakeEngine';

function makeTask(id: string, processing: Task['processing']): Task {
  return {
    id,
    title: `Task ${id}`,
    notes: '',
    processing,
    parent: null,
    deadline: null,
    effort_minutes: null,
    lifecycle: { status: 'open' },
    logged_at: null,
    trashed_at: null,
    assignee_id: null,
    created_by: 'fixture-user',
    updated_by: 'fixture-user',
    completed_by: null,
    repeat_occurrence: null,
    source_url: null,
    tag_ids: [],
    created_at: 0,
    updated_at: 0,
  };
}

const action: DomainAction = { type: 'assign_deadline', task_id: 'a', deadline: '2026-12-10' };

describe('createFakeEngineClient', () => {
  it('is an EngineClient with a complete empty snapshot by default', async () => {
    const engine: EngineClient = createFakeEngineClient();
    expect(await engine.exportJson()).toBe(JSON.stringify(createEmptySnapshot()));
    expect(engine.getUserId()).toBe('fake-user');
    expect(await engine.parseQuickEntry('Read ADR 0002 #notes')).toEqual({
      title: 'Read ADR 0002 #notes', tags: [], deadline: null, effort_minutes: null,
      planning: null, evening_intent: false,
    });
  });

  it('keeps defaults when seed values are explicitly undefined', async () => {
    const headings = [{ id: 'heading' }];
    const engine = createFakeEngineClient({
      tasks: undefined, user_task_plans: undefined, headings, heading_trash_links: undefined,
    });

    expect((await engine.queryView({ view: 'inbox' })).counts.inbox).toBe(0);
    expect(await engine.exportJson()).toBe(JSON.stringify({ ...createEmptySnapshot(), headings }));
  });

  it('isolates seed and query results and uses the same deterministic counts for every view', async () => {
    const tasks = [makeTask('a', 'inbox'), makeTask('b', 'processed')];
    const engine = createFakeEngineClient({ tasks });
    tasks[0].tag_ids.push('outside');
    const inbox = await engine.queryView({ view: 'inbox', today: '2026-12-02' });
    const today = await engine.queryView({ view: 'today', today: '2026-12-03', user_id: 'other' });
    expect(inbox).toEqual({
      view: 'inbox',
      tasks: [makeTask('a', 'inbox'), makeTask('b', 'processed')],
      user_task_plans: [], projects: [], areas: [],
      counts: { inbox: 1, today: 0, upcoming: 0, anytime: 0, someday: 0, logbook: 0, trash: 0 },
    });
    expect(today).toEqual({ ...inbox, view: 'today' });
    inbox.tasks[0].tag_ids.push('query-only');
    expect(await engine.queryView({ view: 'today' })).toEqual(today);
  });

  it('records dispatch arguments and metadata without applying domain actions', async () => {
    const engine = createFakeEngineClient({ tasks: [makeTask('a', 'inbox')] });
    const listener = vi.fn<(event: EngineEvent) => void>();
    engine.subscribe(listener);
    await engine.init({ userId: 'fixture-user', actorType: 'integration' });
    expect(engine.getUserId()).toBe('fixture-user');
    expect(listener).toHaveBeenNthCalledWith(1, { type: 'initialized' });

    const original = await engine.exportJson();
    const first = await engine.dispatch(action);
    const options: DispatchOptions = { opId: 'explicit-op', actorId: 'agent-user', actorType: 'agent', timestampMs: 42 };
    const second = await engine.dispatch(action, options);
    expect(engine.dispatchCalls).toEqual([{ action, options: undefined }, { action, options }]);
    expect(first.op).toEqual({
      action,
      meta: { op_id: 'fake-op-1', actor_id: 'fixture-user', actor_type: 'integration', timestamp_ms: 1 },
      synced: false,
    });
    expect(second.op.meta).toEqual({ op_id: 'explicit-op', actor_id: 'agent-user', actor_type: 'agent', timestamp_ms: 42 });
    expect(second.affected_ids).toEqual([]);
    expect(second.entity_deltas).toEqual({
      upserted_entities: [], deleted_entities: [], upserted_user_plans: [], deleted_user_plans: [],
      upserted_orders: [], deleted_order_keys: [],
    });
    expect(second.snapshot_json).toBe(original);
    expect(await engine.exportJson()).toBe(original);
    expect(listener).toHaveBeenNthCalledWith(2, { type: 'mutation_committed', result: first });
    expect(listener).toHaveBeenNthCalledWith(3, { type: 'mutation_committed', result: second });
  });

  it('replaces its snapshot through JSON and notifies only subscribers still listening', async () => {
    const engine = createFakeEngineClient({ tasks: [makeTask('old', 'processed')] });
    const replacement = createFakeEngineClient({
      tasks: [makeTask('a', 'inbox'), makeTask('b', 'inbox')],
      headings: [{ id: 'heading' }],
      heading_trash_links: { heading: ['a'] },
    });
    const keepListening = vi.fn<(event: EngineEvent) => void>();
    const stopListening = vi.fn<(event: EngineEvent) => void>();
    engine.subscribe(keepListening);
    const unsubscribe = engine.subscribe(stopListening);
    await engine.init();
    unsubscribe();

    const payload = await replacement.exportJson();
    const summary = await engine.importJson(payload);
    expect(summary).toEqual({
      tasks: 2, user_task_plans: 0, projects: 0, areas: 0, headings: 1, checklist_items: 0,
      tags: 0, reminders: 0, repeat_templates: 0, order_entries: 0, external_refs: 0, share_grants: 0,
    });
    expect(await engine.exportJson()).toBe(payload);
    expect((await engine.queryView({ view: 'all' })).counts.inbox).toBe(2);
    expect(keepListening).toHaveBeenLastCalledWith({ type: 'snapshot_imported', summary });
    expect(stopListening).toHaveBeenCalledOnce();

    await engine.close();
    await engine.init();
    expect(keepListening).toHaveBeenCalledTimes(2);
  });

  it('leaves the snapshot and listeners unchanged after failed imports', async () => {
    const engine = createFakeEngineClient({ tasks: [makeTask('a', 'inbox')] });
    const listener = vi.fn<(event: EngineEvent) => void>();
    engine.subscribe(listener);
    const original = await engine.exportJson();

    await expect(engine.importJson('{')).rejects.toThrow(SyntaxError);
    await expect(engine.importJson('{"tasks":"wrong shape"}')).rejects.toThrow('snapshot.tasks');
    expect(await engine.exportJson()).toBe(original);
    expect(listener).not.toHaveBeenCalled();
  });
});
