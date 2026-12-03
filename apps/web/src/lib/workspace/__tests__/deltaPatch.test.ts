import { describe, expect, it, vi } from 'vitest';
import {
  createEmptySnapshot,
  type EntityDeltas,
  type EntityRecord,
  type OrderContext,
  type OrderEntry,
  type Snapshot,
  type Task,
  type UserTaskPlan,
} from '../../engine/client';
import { applyEntityDeltas, createIndexedSnapshot, projectSnapshot, userPlanKey } from '../deltaPatch';

function delta(changes: Partial<EntityDeltas> = {}): EntityDeltas {
  return {
    upserted_entities: [],
    deleted_entities: [],
    upserted_user_plans: [],
    deleted_user_plans: [],
    upserted_orders: [],
    deleted_order_keys: [],
    ...changes,
  };
}

function task(id: string, revision = 1): Task {
  return {
    id, title: `${id} v${revision}`, notes: '', processing: 'inbox', parent: null,
    deadline: null, effort_minutes: null, lifecycle: { status: 'open' }, logged_at: null,
    trashed_at: null, assignee_id: null, created_by: 'user', updated_by: 'user', completed_by: null,
    repeat_occurrence: null, source_url: null, tag_ids: [], created_at: 1, updated_at: revision,
  };
}

function plan(user_id: string, task_id: string, updated_at = 1): UserTaskPlan {
  return { user_id, task_id, updated_at, planning: 'active', evening_intent: false, today_order: null };
}

function order(context: OrderContext, item_id: string, position: string): OrderEntry {
  return { context, item_id, position, updated_at: 1 };
}

function record(kind: string, id: string, data: object): EntityRecord {
  return { kind, id, data: { ...data } };
}

function rows(id: string, revision = 1) {
  return {
    id,
    task: task(id, revision),
    plan: plan('user', id, revision),
    project: {
      id, title: `${id} v${revision}`, notes: '', area_id: null, planning: 'active' as const,
      deadline: null, evening_intent: false, lifecycle: { status: 'open' as const }, logged_at: null,
      trashed_at: null, tag_ids: [], created_by: 'user', updated_by: 'user', created_at: 1, updated_at: revision,
    },
    area: { id, name: `${id} v${revision}`, tag_ids: [], created_by: 'user', updated_by: 'user', created_at: 1, updated_at: revision },
    heading: { id, project_id: id, title: `${id} v${revision}` },
    checklist: { id, task_id: id, title: `${id} v${revision}` },
    tag: { id, name: `${id} v${revision}` },
    reminder: { id, task_id: id, counter: revision },
    repeat: { id, updated_at: revision },
    order: order({ project: id }, id, `rank-${revision}`),
    external: { id, task_id: id, remote_status: `state-${revision}` },
    grant: { scope: { area: id }, user_id: 'user', role: revision === 1 ? 'viewer' : 'editor' },
    links: [`${id}-child-${revision}`],
  };
}

type Rows = ReturnType<typeof rows>;

function completeSnapshot(...items: Rows[]): Snapshot {
  return {
    tasks: items.map((item) => item.task),
    user_task_plans: items.map((item) => item.plan),
    projects: items.map((item) => item.project),
    areas: items.map((item) => item.area),
    headings: items.map((item) => item.heading),
    checklist_items: items.map((item) => item.checklist),
    tags: items.map((item) => item.tag),
    reminders: items.map((item) => item.reminder),
    repeat_templates: items.map((item) => item.repeat),
    order_entries: items.map((item) => item.order),
    external_refs: items.map((item) => item.external),
    share_grants: items.map((item) => item.grant),
    heading_trash_links: Object.fromEntries(items.map((item) => [item.id, item.links])),
  };
}

function entityRecords(item: Rows): EntityRecord[] {
  return [
    record('task', item.id, item.task),
    record('project', item.id, item.project),
    record('area', item.id, item.area),
    record('heading', item.id, item.heading),
    record('checklist_item', item.id, item.checklist),
    record('tag', item.id, item.tag),
    record('reminder', item.id, item.reminder),
    record('repeat_template', item.id, item.repeat),
    record('external_ref', item.id, item.external),
    record('share_grant', `{"area":"${item.id}"}:user`, item.grant),
  ];
}

const orderContexts: [string, OrderContext][] = [
  ['inbox', 'inbox'],
  ['tags', 'tags'],
  ['area:same-id', { area: 'same-id' }],
  ['project:same-id', { project: 'same-id' }],
  ['heading:same-id', { heading: 'same-id' }],
  ['checklist:same-id', { checklist: 'same-id' }],
  ['personal_today:same-id', { personal_today: 'same-id' }],
];

describe('indexed snapshot deltas', () => {
  it('updates, inserts, and deletes every snapshot kind with full snapshot parity', () => {
    const removed = rows('remove');
    const initial = completeSnapshot(rows('keep'), removed);
    const state = createIndexedSnapshot(initial);
    const updated = rows('keep', 2);
    const added = rows('new');
    expect(projectSnapshot(state)).toEqual(initial);

    expect(applyEntityDeltas(state, delta({
      upserted_entities: [...entityRecords(updated), ...entityRecords(added)],
      deleted_entities: entityRecords(removed).map(({ kind, id }) => ({ kind, id })),
      upserted_user_plans: [updated.plan, added.plan],
      deleted_user_plans: [removed.plan],
      upserted_orders: [
        { context_key: 'project:keep', context: updated.order.context, entries: [updated.order] },
        { context_key: 'project:new', context: added.order.context, entries: [added.order] },
      ],
      deleted_order_keys: ['project:remove'],
      upserted_heading_trash_links: [
        { heading_id: 'keep', task_ids: updated.links },
        { heading_id: 'new', task_ids: added.links },
      ],
      deleted_heading_trash_link_ids: ['remove'],
    }))).toBe(true);

    expect(projectSnapshot(state)).toEqual(completeSnapshot(updated, added));
    expect(initial).toEqual(completeSnapshot(rows('keep'), removed));
  });

  it('accepts empty deltas and missing optional links without clearing cached projections', () => {
    const state = createIndexedSnapshot({ ...createEmptySnapshot(), heading_trash_links: undefined });
    const before = projectSnapshot(state);
    expect(applyEntityDeltas(state, { ...delta(), version: 1 })).toBe(true);
    expect(applyEntityDeltas(state, delta({
      upserted_heading_trash_links: undefined, deleted_heading_trash_link_ids: undefined,
    }))).toBe(true);
    const after = projectSnapshot(state);
    expect(after).toEqual(createEmptySnapshot());
    expect(after.tasks).toBe(before.tasks);
    expect(after.order_entries).toBe(before.order_entries);
    expect(after.heading_trash_links).toBe(before.heading_trash_links);
  });

  it.each(orderContexts)('uses the %s context key to replace or delete an entire order group', (key, context) => {
    const other = order(context === 'tags' ? 'inbox' : 'tags', 'same-item', 'other-rank');
    const first = order(context, 'same-item', 'old-rank');
    const removed = order(context, 'expired-item', 'another-rank');
    const current = order(context, 'same-item', 'new-rank');
    const initial = { ...createEmptySnapshot(), order_entries: [other, first, removed] };
    const state = createIndexedSnapshot(initial);
    expect(state.order_entries.get(key)).toEqual([first, removed]);

    expect(applyEntityDeltas(state, delta({ upserted_orders: [
      { context_key: key, context, entries: [current] },
    ] }))).toBe(true);
    expect(projectSnapshot(state)).toEqual({ ...initial, order_entries: [other, current] });

    expect(applyEntityDeltas(state, delta({ deleted_order_keys: [key] }))).toBe(true);
    expect(projectSnapshot(state)).toEqual({ ...initial, order_entries: [other] });
  });

  it('keeps distinct plan tuples, reminders for one task, and scope/user grants', () => {
    const keptPlans = [plan('a', 'b:c'), plan('a:b', 'other'), plan('other', 'c')];
    const removedPlan = plan('a:b', 'c');
    const keptReminder = { id: 'keep', task_id: 'c' };
    const keptGrants = [
      { scope: { area: 'same-id' }, user_id: 'same-user' },
      { scope: { project: 'same-id' }, user_id: 'other-user' },
    ];
    const expected = {
      ...createEmptySnapshot(), user_task_plans: keptPlans, reminders: [keptReminder], share_grants: keptGrants,
    };
    const state = createIndexedSnapshot({
      ...expected,
      user_task_plans: [...keptPlans, removedPlan],
      reminders: [keptReminder, { id: 'remove', task_id: 'c' }],
      share_grants: [...keptGrants, { scope: { project: 'same-id' }, user_id: 'same-user' }],
    });
    expect(state.user_task_plans.get(userPlanKey(removedPlan))).toBe(removedPlan);
    expect(applyEntityDeltas(state, delta({
      deleted_entities: [
        { kind: 'reminder', id: 'remove' },
        { kind: 'share_grant', id: '{"project":"same-id"}:same-user' },
      ],
      deleted_user_plans: [removedPlan],
    }))).toBe(true);
    expect(projectSnapshot(state)).toEqual(expected);
  });

  it('takes the last same-key upsert, then applies deletions, without merging row fields', () => {
    const keptTag = { id: 'keep', name: 'last' };
    const keptPlan = plan('user', 'keep', 2);
    const keptOrder = order('inbox', 'item', 'last');
    const removedOrder = order('tags', 'item', 'deleted');
    const state = createIndexedSnapshot({
      ...createEmptySnapshot(),
      tags: [{ id: 'keep', name: 'initial', obsolete: true }],
      heading_trash_links: { empty: ['old-child'], 'generic-delete': ['old-child'] },
    });
    expect(applyEntityDeltas(state, delta({
      upserted_entities: [
        record('tag', 'keep', { id: 'keep', name: 'first', obsolete: true }),
        record('tag', 'keep', keptTag),
        record('tag', 'remove', { id: 'remove' }),
        record('heading_trash_link', 'keep', { heading_id: 'keep', task_ids: ['generic'] }),
        record('heading_trash_link', 'generic-upsert', { task_ids: ['child', ''] }),
      ],
      deleted_entities: [
        { kind: 'tag', id: 'remove' },
        { kind: 'heading_trash_link', id: 'keep' },
        { kind: 'heading_trash_link', id: 'generic-delete' },
      ],
      upserted_user_plans: [plan('user', 'keep'), keptPlan, plan('user', 'remove')],
      deleted_user_plans: [plan('user', 'remove')],
      upserted_orders: [
        { context_key: 'inbox', context: 'inbox', entries: [order('inbox', 'item', 'first')] },
        { context_key: 'inbox', context: 'inbox', entries: [keptOrder] },
        { context_key: 'tags', context: 'tags', entries: [removedOrder] },
      ],
      deleted_order_keys: ['tags'],
      upserted_heading_trash_links: [
        { heading_id: 'keep', task_ids: ['first'] },
        { heading_id: 'keep', task_ids: ['', 'last'] },
        { heading_id: 'remove', task_ids: ['child'] },
        { heading_id: 'empty', task_ids: [''] },
      ],
      deleted_heading_trash_link_ids: ['remove'],
    }))).toBe(true);
    expect(projectSnapshot(state)).toEqual({
      ...createEmptySnapshot(),
      tags: [keptTag], user_task_plans: [keptPlan], order_entries: [keptOrder],
      heading_trash_links: { keep: ['last'], 'generic-upsert': ['child'] },
    });
  });

  it('does not project arrays while applying a small patch to 20,000 tasks', () => {
    const tasks = Array.from({ length: 20_000 }, (_, i) => task(`task-${i}`));
    const initial = { ...createEmptySnapshot(), tasks, tags: [{ id: 'unchanged' }] };
    const state = createIndexedSnapshot(initial);
    const before = projectSnapshot(state);
    const projectTasks = vi.spyOn(state.tasks, 'project');
    const projectTags = vi.spyOn(state.tags, 'project');
    const updated = task('task-5', 2);
    const added = task('added');
    expect(applyEntityDeltas(state, delta({
      upserted_entities: [record('task', 'task-5', updated), record('task', 'added', added)],
      deleted_entities: [{ kind: 'task', id: 'task-8' }],
    }))).toBe(true);
    expect(projectTasks).not.toHaveBeenCalled();
    expect(projectTags).not.toHaveBeenCalled();
    expect(state.tasks.get('task-5')).toEqual(updated);
    expect(state.tasks.get('task-8')).toBeUndefined();

    const expectedTasks = tasks.slice();
    expectedTasks[5] = updated;
    expectedTasks.splice(8, 1);
    expectedTasks.push(added);
    const after = projectSnapshot(state);
    expect(after).toEqual({ ...initial, tasks: expectedTasks });
    expect(after.tags).toBe(before.tags);
    expect(before.tasks[5]).toBe(tasks[5]);
  });

  it('requests a full refresh for absent or unsupported deltas without applying a partial patch', () => {
    const initial = completeSnapshot(rows('keep'));
    const state = createIndexedSnapshot(initial);
    const before = projectSnapshot(state);
    const knownUpdate = record('task', 'keep', task('keep', 2));
    expect(applyEntityDeltas(state)).toBe(false);
    expect(applyEntityDeltas(state, { ...delta({ upserted_entities: [knownUpdate] }), version: 2 })).toBe(false);
    expect(applyEntityDeltas(state, delta({
      upserted_entities: [knownUpdate, record('future_kind', 'a', {})],
    }))).toBe(false);
    expect(applyEntityDeltas(state, delta({
      upserted_entities: [knownUpdate], deleted_entities: [{ kind: 'toString', id: 'a' }],
    }))).toBe(false);
    const after = projectSnapshot(state);
    expect(after).toEqual(initial);
    expect(after.tasks).toBe(before.tasks);
  });

  it.each<[string, Partial<Record<keyof EntityDeltas, unknown>>]>([
    ['missing required list', { upserted_orders: undefined }],
    ['non-array required list', { deleted_user_plans: {} }],
    ['non-array optional list', { upserted_heading_trash_links: null }],
    ['null entity record', { upserted_entities: [record('tag', 'keep', { id: 'keep' }), null] }],
    ['array entity data', { upserted_entities: [{ kind: 'task', id: 'keep', data: [] }] }],
    ['null heading entity data', {
      upserted_entities: [record('tag', 'keep', { id: 'keep' }), { kind: 'heading_trash_link', id: 'keep', data: null }],
    }],
    ['non-string entity kind', { deleted_entities: [{ kind: ['task'], id: 'keep' }] }],
    ['missing entity id', { deleted_entities: [{ kind: 'task' }] }],
    ['missing user plan key', { upserted_user_plans: [plan('user', 'keep', 2), { task_id: 'keep' }] }],
    ['non-string user plan key', { deleted_user_plans: [{ user_id: 'user', task_id: 1 }] }],
    ['missing order key', { upserted_orders: [{ entries: [] }] }],
    ['non-array order entries', { upserted_orders: [{ context_key: 'project:keep', entries: null }] }],
    ['non-string deleted order key', { deleted_order_keys: ['project:remove', null] }],
    ['non-string heading link key', { upserted_heading_trash_links: [{ heading_id: 1, task_ids: [] }] }],
    ['non-array heading link task ids', { upserted_heading_trash_links: [{ heading_id: 'keep', task_ids: null }] }],
    ['non-string deleted heading link key', { deleted_heading_trash_link_ids: ['remove', 1] }],
    ['sparse delete list', { deleted_heading_trash_link_ids: new Array<string>(1) }],
  ])('returns false for %s without changing any index', (_name, invalidFields) => {
    const removed = rows('remove');
    const initial = completeSnapshot(rows('keep'), removed);
    const state = createIndexedSnapshot(initial);
    const before = projectSnapshot(state);
    const updated = rows('keep', 2);
    const valid = delta({
      upserted_entities: entityRecords(updated),
      deleted_entities: entityRecords(removed).map(({ kind, id }) => ({ kind, id })),
      upserted_user_plans: [updated.plan],
      deleted_user_plans: [removed.plan],
      upserted_orders: [{ context_key: 'project:keep', context: updated.order.context, entries: [updated.order] }],
      deleted_order_keys: ['project:remove'],
      upserted_heading_trash_links: [{ heading_id: 'keep', task_ids: updated.links }],
      deleted_heading_trash_link_ids: ['remove'],
    });

    expect(applyEntityDeltas(state, Object.assign(valid, invalidFields))).toBe(false);
    const after = projectSnapshot(state);
    expect(after).toEqual(initial);
    const projections = Object.values(after);
    for (const [i, projection] of Object.values(before).entries()) expect(projections[i]).toBe(projection);
  });
});
