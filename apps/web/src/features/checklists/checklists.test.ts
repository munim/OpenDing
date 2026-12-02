import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  clearAllFieldDrafts,
  loadFieldDraft,
  makeChecklistDraftKey,
  saveFieldDraft,
} from '../../lib/drafts';
import type { DomainAction, EngineClient, OrderEntry, Task } from '../../lib/engine/client';
import ChecklistEditor from './ChecklistEditor.svelte';
import InlineChecklistPeek from './InlineChecklistPeek.svelte';
import TaskRowWithPeek from './TaskRowWithPeek.svelte';
import {
  buildOrderKeysBetween,
  midpointOrderKey,
  parsePastedChecklistLines,
  sortChecklistItems,
  type ChecklistItemEntity,
} from './model';

function makeStep(
  id: string,
  text: string,
  completed = false,
  task_id = 't1',
  created_at = 1,
): ChecklistItemEntity {
  return {
    id,
    task_id,
    text,
    completed,
    created_at,
    updated_at: created_at,
  };
}

function makeMockEngine(shouldFail = false): {
  client: EngineClient;
  dispatched: DomainAction[];
} {
  const dispatched: DomainAction[] = [];
  const client = {
    init: vi.fn(),
    dispatch: vi.fn(async (action: DomainAction) => {
      if (shouldFail) throw new Error('unsupported action');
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
    exportJson: vi.fn(async () => '{}'),
    importJson: vi.fn(),
    parseQuickEntry: vi.fn(),
    getUserId: vi.fn(() => 'u1'),
    close: vi.fn(),
  } as unknown as EngineClient;

  return { client, dispatched };
}

function makeTask(id: string, title: string): Task {
  return {
    id,
    title,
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
  };
}

describe('checklist helpers', () => {
  it('strips bullet, checkbox, and numbered prefixes when splitting pasted lines', () => {
    const pasted = [
      '- First item',
      '* Second item',
      '• Third item',
      '[ ] Fourth item',
      '- [x] Fifth item',
      '1. Sixth item',
      '2) Seventh item',
      '   ',
    ].join('\n');

    expect(parsePastedChecklistLines(pasted)).toEqual([
      'First item',
      'Second item',
      'Third item',
      'Fourth item',
      'Fifth item',
      'Sixth item',
      'Seventh item',
    ]);
  });

  it('orders checklist items using OrderEntry keys in checklist context', () => {
    const items = [
      makeStep('c1', 'Alpha', false, 't1', 10),
      makeStep('c2', 'Beta', false, 't1', 20),
      makeStep('c3', 'Gamma', false, 't1', 30),
    ];
    const orders: OrderEntry[] = [
      { context: { checklist: 't1' }, item_id: 'c3', position: '00001000', updated_at: 1 },
      { context: { checklist: 't1' }, item_id: 'c1', position: '00002000', updated_at: 1 },
      { context: { checklist: 't1' }, item_id: 'c2', position: '00003000', updated_at: 1 },
    ];

    expect(sortChecklistItems('t1', items, orders).map((s) => s.id)).toEqual(['c3', 'c1', 'c2']);
  });

  it('validates strict lexicographic bounds in midpointOrderKey/buildOrderKeysBetween', () => {
    // Tight/impossible bounds return null so callers cleanly re-index affected span
    expect(midpointOrderKey('a', 'a0')).toBeNull();
    expect(midpointOrderKey('00001000', '00001000')).toBeNull();
    expect(buildOrderKeysBetween('a', 'a0', 2)).toBeNull();

    const between = buildOrderKeysBetween('00001000', '00002000', 3);
    expect(between).not.toBeNull();
    expect('00001000' < between![0]!).toBe(true);
    expect(between![0]! < between![1]!).toBe(true);
    expect(between![1]! < between![2]!).toBe(true);
    expect(between![2]! < '00002000').toBe(true);
  });
});

describe('InlineChecklistPeek & TaskRowWithPeek', () => {
  it('toggles steps and adds inline steps via Enter with engine dispatch', async () => {
    const { client, dispatched } = makeMockEngine();
    const onMutated = vi.fn();
    const items = [makeStep('c1', 'Draft copy', false, 't1', 1), makeStep('c2', 'Ship', true, 't1', 2)];

    render(InlineChecklistPeek, {
      props: {
        taskId: 't1',
        items,
        engineClient: client,
        onMutated,
      },
    });

    await fireEvent.click(screen.getByTestId('inline-chk-toggle-c1'));
    expect(dispatched[0]).toEqual({
      type: 'toggle_checklist_item',
      item_id: 'c1',
      completed: true,
    });
    expect(onMutated).toHaveBeenCalledTimes(1);

    const addInput = screen.getByTestId('inline-chk-add-t1') as HTMLInputElement;
    await fireEvent.input(addInput, { target: { value: 'Verify rollout' } });
    await fireEvent.keyDown(addInput, { key: 'Enter' });

    const upsertCall = dispatched.find(
      (a) => (a as unknown as { type: string }).type === 'upsert_checklist_item',
    ) as unknown as { type: string; item_id: string; task_id: string; text: string; completed: boolean };
    expect(upsertCall).toMatchObject({
      type: 'upsert_checklist_item',
      task_id: 't1',
      text: 'Verify rollout',
      completed: false,
    });

    // Must re-index ALL combined items (existing unordered items + appended item) in order
    await waitFor(() => {
      const reorderCalls = dispatched.filter(
        (a) => (a as unknown as { type: string }).type === 'reorder_item',
      ) as unknown as Array<{ type: string; item_id: string; position: string }>;
      expect(reorderCalls.map((r) => r.item_id)).toEqual(['c1', 'c2', upsertCall.item_id]);
      const orders: OrderEntry[] = reorderCalls.map((r) => ({
        context: { checklist: 't1' },
        item_id: r.item_id,
        position: r.position,
        updated_at: 1,
      }));
      const sorted = sortChecklistItems(
        't1',
        [...items, makeStep(upsertCall.item_id, 'Verify rollout', false, 't1', 3)],
        orders,
      );
      expect(sorted.map((s) => s.text)).toEqual(['Draft copy', 'Ship', 'Verify rollout']);
    });
  });

  it('expands InlineChecklistPeek directly beneath a collapsed TaskRow when badge is clicked', async () => {
    const task = { ...makeTask('t1', 'Release checklist'), notes: 'Double-check changelog' };
    const items = [makeStep('c1', 'Tag release', true, 't1', 1), makeStep('c2', 'Notify team', false, 't1', 2)];

    const { container } = render(TaskRowWithPeek, {
      props: {
        context: {
          task,
          tags: [],
          isEvening: false,
          isOverdue: false,
          isToday: false,
        },
        checklistItems: items,
      },
    });

    const titleFlow = container.querySelector('.spine-title-flow')!;
    const badge = screen.getByTestId('checklist-badge-t1');
    const notesGlyph = screen.getByTestId('notes-glyph-t1');
    expect(titleFlow).toContainElement(notesGlyph);
    expect(titleFlow).toContainElement(badge);
    expect(container.querySelector('.spine-meta')).toBeNull();
    expect(badge).toHaveTextContent('1/2');
    expect(screen.queryByTestId('inline-chk-peek-t1')).toBeNull();

    await fireEvent.click(badge);
    expect(screen.getByTestId('inline-chk-peek-t1')).toBeInTheDocument();

    // Local fallback toggle without engineClient updates badge to 2/2
    await fireEvent.click(screen.getByTestId('inline-chk-toggle-c2'));
    expect(screen.getByTestId('checklist-badge-t1')).toHaveTextContent('2/2');
  });
});

describe('ChecklistEditor', () => {
  afterEach(() => {
    clearAllFieldDrafts();
  });
  it('inserts a step below on Enter and removes empty step on Backspace focusing previous', async () => {
    const { client, dispatched } = makeMockEngine();
    const initial = [makeStep('c1', 'First', false, 't1', 1), makeStep('c2', 'Second', false, 't1', 2)];

    render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    const firstInput = screen.getByTestId('checklist-step-input-c1') as HTMLInputElement;
    firstInput.focus();
    await fireEvent.input(firstInput, { target: { value: 'First edited' } });
    await fireEvent.keyDown(firstInput, { key: 'Enter' });

    await waitFor(() => {
      const allInputs = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
      expect(allInputs).toHaveLength(3);
      expect(document.activeElement).toBe(allInputs[1]);
    });

    // Committing edited first step on Enter must NOT double-commit when focus shifts
    const firstUpserts = dispatched.filter(
      (a) =>
        (a as unknown as { type: string; item_id?: string }).type === 'upsert_checklist_item' &&
        (a as unknown as { item_id?: string }).item_id === 'c1',
    );
    expect(firstUpserts).toHaveLength(1);

    const allInputs = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];

    // Backspace on the newly inserted empty middle step removes it and focuses previous (First)
    await fireEvent.keyDown(allInputs[1]!, { key: 'Backspace' });

    await waitFor(() => {
      const remainingInputs = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
      expect(remainingInputs).toHaveLength(2);
      expect(document.activeElement).toBe(firstInput);
    });
  });

  it('prunes empty unpersisted drafts on blur so external prop sync stays unblocked', async () => {
    const { client } = makeMockEngine();
    const initial = [makeStep('c1', 'First', false, 't1', 1)];

    const { rerender } = render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    const firstInput = screen.getByTestId('checklist-step-input-c1') as HTMLInputElement;
    firstInput.focus();
    await fireEvent.keyDown(firstInput, { key: 'Enter' });

    await waitFor(() => {
      expect(screen.getAllByPlaceholderText('Step…')).toHaveLength(2);
    });

    // Blur the empty unpersisted draft -> pruned immediately
    const draftInput = screen.getAllByPlaceholderText('Step…')[1]!;
    await fireEvent.blur(draftInput);

    await waitFor(() => {
      expect(screen.getAllByPlaceholderText('Step…')).toHaveLength(1);
    });

    // External prop updates now sync cleanly
    await rerender({
      taskId: 't1',
      items: [makeStep('c1', 'First', false, 't1', 1), makeStep('c2', 'Synced externally', false, 't1', 2)],
      engineClient: client,
    });

    await waitFor(() => {
      const synced = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
      expect(synced.map((el) => el.value)).toEqual(['First', 'Synced externally']);
    });
  });

  it('splits multi-line paste into multiple steps and dispatches upsert_checklist_item', async () => {
    const { client, dispatched } = makeMockEngine();
    const initial = [makeStep('c1', 'Existing', false, 't1', 1)];

    render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    const addInput = screen.getByTestId('checklist-add-input');
    await fireEvent.paste(addInput, {
      clipboardData: {
        getData: () => '- One\n* Two\n[ ] Three\n1. Four',
      },
    });

    const inputs = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
    expect(inputs.map((i) => i.value)).toEqual(['Existing', 'One', 'Two', 'Three', 'Four']);

    await waitFor(() => {
      const upserts = dispatched.filter(
        (a) => (a as unknown as { type: string }).type === 'upsert_checklist_item',
      );
      expect(upserts).toHaveLength(4);
    });
  });

  it('splits multi-line paste inside an existing step input right below it', async () => {
    const { client, dispatched } = makeMockEngine();
    const initial = [makeStep('c1', 'First', false, 't1', 1), makeStep('c2', 'Last', false, 't1', 2)];

    render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    const firstInput = screen.getByTestId('checklist-step-input-c1');
    await fireEvent.paste(firstInput, {
      clipboardData: {
        getData: () => '- Middle A\n- Middle B',
      },
    });

    const inputs = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
    expect(inputs.map((i) => i.value)).toEqual(['First', 'Middle A', 'Middle B', 'Last']);

    await waitFor(() => {
      const upserts = dispatched.filter(
        (a) => (a as unknown as { type: string }).type === 'upsert_checklist_item',
      );
      expect(upserts).toHaveLength(2); // 2 newly inserted steps only (unchanged c1 is not upserted)
      expect(
        upserts.some((a) => (a as unknown as { item_id?: string }).item_id === 'c1'),
      ).toBe(false);
    });
  });

  it('reorders steps via Alt+ArrowUp/Down and dispatches reorder_item', async () => {
    const { client, dispatched } = makeMockEngine();
    const initial = [
      makeStep('c1', 'Step A', false, 't1', 1),
      makeStep('c2', 'Step B', false, 't1', 2),
      makeStep('c3', 'Step C', false, 't1', 3),
    ];

    render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    const stepB = screen.getByTestId('checklist-step-input-c2');
    await fireEvent.keyDown(stepB, { key: 'ArrowUp', altKey: true });

    const inputs = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
    expect(inputs.map((i) => i.value)).toEqual(['Step B', 'Step A', 'Step C']);

    await waitFor(() => {
      const reorderActions = dispatched.filter(
        (a) => (a as unknown as { type: string }).type === 'reorder_item',
      );
      expect(reorderActions.length).toBeGreaterThanOrEqual(3);
      expect(reorderActions[0]).toMatchObject({
        type: 'reorder_item',
        context: { checklist: 't1' },
      });
    });
  });

  it('reorders steps via drag-and-drop and dispatches reorder_item', async () => {
    const { client, dispatched } = makeMockEngine();
    const initial = [
      makeStep('c1', 'Alpha', false, 't1', 1),
      makeStep('c2', 'Beta', false, 't1', 2),
      makeStep('c3', 'Gamma', false, 't1', 3),
    ];

    render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    const rowAlpha = screen.getByTestId('checklist-step-c1');
    const rowGamma = screen.getByTestId('checklist-step-c3');

    await fireEvent.dragStart(rowAlpha);
    await fireEvent.dragOver(rowGamma);
    await fireEvent.drop(rowGamma);

    const inputs = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
    expect(inputs.map((i) => i.value)).toEqual(['Beta', 'Gamma', 'Alpha']);

    await waitFor(() => {
      const reorderActions = dispatched.filter(
        (a) => (a as unknown as { type: string }).type === 'reorder_item',
      );
      expect(reorderActions.length).toBeGreaterThanOrEqual(3);
    });
  });

  it('supports Check all / Uncheck all across every step', async () => {
    const { client, dispatched } = makeMockEngine();
    const initial = [
      makeStep('c1', 'Step A', false, 't1', 1),
      makeStep('c2', 'Step B', true, 't1', 2),
    ];

    render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    const toggleAll = screen.getByTestId('checklist-toggle-all');
    expect(toggleAll).toHaveTextContent('Check all');

    await fireEvent.click(toggleAll);
    expect(toggleAll).toHaveTextContent('Uncheck all');
    expect(screen.getByTestId('checklist-progress-count')).toHaveTextContent('2/2');

    await fireEvent.click(toggleAll);
    expect(toggleAll).toHaveTextContent('Check all');
    expect(screen.getByTestId('checklist-progress-count')).toHaveTextContent('0/2');

    const toggles = dispatched.filter(
      (a) => (a as unknown as { type: string }).type === 'toggle_checklist_item',
    );
    expect(toggles).toHaveLength(3); // 1 checked + 2 unchecked
  });

  it('protects focused step input value/caret and row order from remote items updates; clean blur adopts remote', async () => {
    const { client, dispatched } = makeMockEngine();
    const initial = [
      makeStep('c1', 'Alpha', false, 't1', 1),
      makeStep('c2', 'Beta', false, 't1', 2),
    ];

    const { rerender } = render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    const c1Input = screen.getByTestId('checklist-step-input-c1') as HTMLInputElement;
    c1Input.focus();
    await fireEvent.focus(c1Input);
    c1Input.setSelectionRange(2, 2);

    // Remote sync reorders steps and edits c1 text while c1 is focused
    await rerender({
      taskId: 't1',
      items: [
        makeStep('c2', 'Beta remote', false, 't1', 2),
        makeStep('c1', 'Alpha remote', false, 't1', 1),
      ],
      engineClient: client,
    });

    const inputsDuringFocus = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
    expect(inputsDuringFocus.map((el) => el.value)).toEqual(['Alpha', 'Beta']);
    expect(c1Input.selectionStart).toBe(2);
    expect(c1Input.selectionEnd).toBe(2);

    // Clean blur: does not upsert unchanged step, adopts remote text + deferred order
    await fireEvent.blur(c1Input);
    expect(dispatched).toHaveLength(0);
    const inputsAfterBlur = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
    expect(inputsAfterBlur.map((el) => el.value)).toEqual(['Beta remote', 'Alpha remote']);
  });

  it('commits dirty focused step with captured taskId even if taskId switches during await', async () => {
    let resolveDispatch!: () => void;
    const dispatched: DomainAction[] = [];
    const client = {
      dispatch: vi.fn(
        (action: DomainAction) =>
          new Promise((resolve) => {
            dispatched.push(action);
            resolveDispatch = () =>
              resolve({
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
              });
          }),
      ),
    } as unknown as EngineClient;

    const { rerender } = render(ChecklistEditor, {
      props: {
        taskId: 't-old',
        items: [makeStep('c1', 'Original', false, 't-old', 1)],
        engineClient: client,
      },
    });

    const c1Input = screen.getByTestId('checklist-step-input-c1') as HTMLInputElement;
    c1Input.focus();
    await fireEvent.focus(c1Input);
    await fireEvent.input(c1Input, { target: { value: 'Edited local' } });

    const blurPromise = fireEvent.blur(c1Input);

    // Switch to another task while dispatch is still in flight
    await rerender({
      taskId: 't-new',
      items: [makeStep('c9', 'New task step', false, 't-new', 1)],
      engineClient: client,
    });

    resolveDispatch();
    await blurPromise;

    expect(dispatched).toEqual([
      {
        type: 'upsert_checklist_item',
        item_id: 'c1',
        task_id: 't-old',
        text: 'Edited local',
        completed: false,
      },
    ]);
    expect(screen.getByTestId('checklist-step-input-c9')).toHaveValue('New task step');
  });

  it('preserves live remote completed flag on dirty text blur and preserves deferred remote order on multiline paste', async () => {
    const { client, dispatched } = makeMockEngine();
    const initial = [
      makeStep('c1', 'First', false, 't1', 1),
      makeStep('c2', 'Second', false, 't1', 2),
    ];

    const { rerender } = render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    const c1Input = screen.getByTestId('checklist-step-input-c1') as HTMLInputElement;
    c1Input.focus();
    await fireEvent.focus(c1Input);

    // Remote sync checks c1 AND reorders [c2, c1] while c1 is focused
    await rerender({
      taskId: 't1',
      items: [
        makeStep('c2', 'Second', false, 't1', 2),
        makeStep('c1', 'First', true, 't1', 1),
      ],
      orderEntries: [
        { context: { checklist: 't1' }, item_id: 'c2', position: '00001000', updated_at: 2 },
        { context: { checklist: 't1' }, item_id: 'c1', position: '00002000', updated_at: 2 },
      ],
      engineClient: client,
    });

    // Multiline paste into c1 writes order keys ONLY for the 2 newly pasted steps (never rewriting c1/c2)
    await fireEvent.paste(c1Input, {
      clipboardData: {
        getData: () => '- Pasted A\n- Pasted B',
      },
    });

    await waitFor(() => {
      const reorders = dispatched.filter(
        (a) => (a as unknown as { type: string }).type === 'reorder_item',
      ) as Array<{ item_id: string; position: string }>;
      expect(reorders).toHaveLength(2);
      expect(reorders.some((r) => r.item_id === 'c1' || r.item_id === 'c2')).toBe(false);
      // Both pasted steps sort strictly after c1 ('00002000') in ascending order
      expect('00002000' < reorders[0]!.position).toBe(true);
      expect(reorders[0]!.position < reorders[1]!.position).toBe(true);
    });

    // Dirty text blur on c1 must preserve live remote completed: true
    dispatched.length = 0;
    c1Input.focus();
    await fireEvent.focus(c1Input);
    await fireEvent.input(c1Input, { target: { value: 'First edited' } });
    await fireEvent.blur(c1Input);

    await waitFor(() => {
      expect(dispatched).toContainEqual({
        type: 'upsert_checklist_item',
        item_id: 'c1',
        task_id: 't1',
        text: 'First edited',
        completed: true,
      });
    });
  });

  it('includes newly created empty anchor step in persisted order and respects concurrent remote reorder during paste await', async () => {
    let releaseFirstUpsert!: () => void;
    let upsertCount = 0;
    const dispatched: DomainAction[] = [];
    const client = {
      dispatch: vi.fn((action: DomainAction) => {
        dispatched.push(action);
        if ((action as unknown as { type: string }).type === 'upsert_checklist_item') {
          upsertCount += 1;
          if (upsertCount === 1) {
            return new Promise((resolve) => {
              releaseFirstUpsert = () =>
                resolve({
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
                });
            });
          }
        }
        return Promise.resolve({
          op: { meta: { op_id: 'op', actor_id: 'u1', actor_type: 'human', timestamp_ms: 1 }, action, synced: false },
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
        });
      }),
    } as unknown as EngineClient;

    const initial = [
      makeStep('c1', 'First', false, 't1', 1),
      makeStep('c2', 'Second', false, 't1', 2),
    ];

    const { rerender } = render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        engineClient: client,
      },
    });

    // Press Enter on c1 to insert a brand-new empty step right below c1
    const c1Input = screen.getByTestId('checklist-step-input-c1') as HTMLInputElement;
    c1Input.focus();
    await fireEvent.focus(c1Input);
    await fireEvent.keyDown(c1Input, { key: 'Enter' });

    await waitFor(() => {
      expect(screen.getAllByPlaceholderText('Step…')).toHaveLength(3);
    });

    const newEmptyInput = screen.getAllByPlaceholderText('Step…')[1] as HTMLInputElement;
    const newAnchorId = newEmptyInput.dataset.testid!.replace('checklist-step-input-', '');

    // Start multiline paste into the newly created empty step
    const pastePromise = fireEvent.paste(newEmptyInput, {
      clipboardData: {
        getData: () => '- Anchor Line\n- Second Line',
      },
    });

    // While first upsert is STILL awaiting, a snapshot arrives containing [c2, c1, newAnchor]
    // (simulating both a remote reorder AND the post-upsert snapshot already including newAnchor at the end!)
    await rerender({
      taskId: 't1',
      items: [
        makeStep('c2', 'Second', false, 't1', 2),
        makeStep('c1', 'First', false, 't1', 1),
        makeStep(newAnchorId, 'Anchor Line', false, 't1', 3),
      ],
      orderEntries: [
        { context: { checklist: 't1' }, item_id: 'c2', position: '00001000', updated_at: 2 },
        { context: { checklist: 't1' }, item_id: 'c1', position: '00002000', updated_at: 2 },
      ],
      engineClient: client,
    });

    releaseFirstUpsert();
    await pastePromise;

    await waitFor(() => {
      const reorders = dispatched.filter(
        (a) => (a as unknown as { type: string }).type === 'reorder_item',
      ) as Array<{ item_id: string; position: string }>;
      // Only newly created anchor + second pasted line receive order keys (existing c2/c1 untouched!)
      expect(reorders).toHaveLength(2);
      expect(reorders.some((r) => r.item_id === 'c1' || r.item_id === 'c2')).toBe(false);
      expect(reorders[0]?.item_id).toBe(newAnchorId);
      // Positioned strictly after c1 ('00002000') in ascending order
      expect('00002000' < reorders[0]!.position).toBe(true);
      expect(reorders[0]!.position < reorders[1]!.position).toBe(true);
    });
  });

  it('keeps appended steps at the bottom of an unkeyed checklist and resolves tight collided bounds', async () => {
    // 1. Appending to an unkeyed checklist keys preceding unkeyed rows so appended step stays at bottom
    const { client, dispatched } = makeMockEngine();
    const initial = [
      makeStep('c1', 'First', false, 't1', 1),
      makeStep('c2', 'Second', false, 't1', 2),
    ];
    render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items: initial,
        orderEntries: [],
        engineClient: client,
      },
    });
    const addInput = screen.getByTestId('checklist-add-input');
    await fireEvent.input(addInput, { target: { value: 'Third' } });
    await fireEvent.keyDown(addInput, { key: 'Enter' });

    await waitFor(() => {
      const reorders = dispatched.filter(
        (a) => (a as unknown as { type: string }).type === 'reorder_item',
      ) as Array<{ item_id: string; position: string; context: { checklist: string } }>;
      expect(reorders).toHaveLength(3);
      const thirdUpsert = dispatched.find(
        (a) => (a as unknown as { type: string }).type === 'upsert_checklist_item',
      ) as { item_id: string };
      const allItems = [...initial, makeStep(thirdUpsert.item_id, 'Third', false, 't1', 3)];
      const orderEntries: OrderEntry[] = reorders.map((r) => ({
        context: r.context,
        item_id: r.item_id,
        position: r.position,
        updated_at: 10,
      }));
      expect(sortChecklistItems('t1', allItems, orderEntries).map((s) => s.text)).toEqual([
        'First',
        'Second',
        'Third',
      ]);
    });

    // 2. Tight collided bounds ("a" vs "a0") cleanly re-index affected span so order stays valid
    const { client: client2, dispatched: dispatched2 } = makeMockEngine();
    const tightItems = [
      makeStep('k1', 'One', false, 't2', 1),
      makeStep('k2', 'Two', false, 't2', 2),
    ];
    const tightOrders: OrderEntry[] = [
      { context: { checklist: 't2' }, item_id: 'k1', position: 'a', updated_at: 1 },
      { context: { checklist: 't2' }, item_id: 'k2', position: 'a0', updated_at: 1 },
    ];
    render(ChecklistEditor, {
      props: {
        taskId: 't2',
        items: tightItems,
        orderEntries: tightOrders,
        engineClient: client2,
      },
    });
    const k1Input = screen.getByTestId('checklist-step-input-k1');
    await fireEvent.paste(k1Input, {
      clipboardData: { getData: () => '- Mid A\n- Mid B' },
    });

    await waitFor(() => {
      const reorders = dispatched2.filter(
        (a) => (a as unknown as { type: string }).type === 'reorder_item',
      ) as Array<{ item_id: string; position: string; context: { checklist: string } }>;
      expect(reorders.length).toBeGreaterThanOrEqual(3);
      const upserts = dispatched2.filter(
        (a) => (a as unknown as { type: string }).type === 'upsert_checklist_item',
      ) as Array<{ item_id: string; text: string }>;
      const allItems = [
        ...tightItems,
        ...upserts.map((u, idx) => makeStep(u.item_id, u.text, false, 't2', 10 + idx)),
      ];
      const mergedOrders = new Map(tightOrders.map((o) => [o.item_id, o]));
      for (const r of reorders) {
        mergedOrders.set(r.item_id, {
          context: r.context,
          item_id: r.item_id,
          position: r.position,
          updated_at: 20,
        });
      }
      expect(
        sortChecklistItems('t2', allItems, Array.from(mergedOrders.values())).map((s) => s.text),
      ).toEqual(['One', 'Mid A', 'Mid B', 'Two']);
    });
  });

  it('supports readOnly text lock and emits onFocusStep/onBlurStep without flickering between steps', async () => {
    const onFocusStep = vi.fn();
    const onBlurStep = vi.fn();
    const items = [
      makeStep('c1', 'First step', false, 't1', 1),
      makeStep('c2', 'Second step', false, 't1', 2),
    ];

    const { rerender, unmount } = render(ChecklistEditor, {
      props: {
        taskId: 't1',
        items,
        readOnly: true,
        onFocusStep,
        onBlurStep,
      },
    });

    const step1 = screen.getByTestId('checklist-step-input-c1') as HTMLInputElement;
    const step2 = screen.getByTestId('checklist-step-input-c2') as HTMLInputElement;
    const addInput = screen.getByTestId('checklist-add-input') as HTMLInputElement;

    expect(step1).toBeDisabled();
    expect(addInput).toBeDisabled();
    await fireEvent.focus(step1);
    expect(onFocusStep).not.toHaveBeenCalled();

    // Unlock readOnly -> focus emits once, moving between steps does not blur-flicker, blurring outside emits onBlurStep
    await rerender({
      taskId: 't1',
      items,
      readOnly: false,
      onFocusStep,
      onBlurStep,
    });
    expect(step1).not.toBeDisabled();
    await fireEvent.focus(step1);
    expect(onFocusStep).toHaveBeenCalledTimes(1);

    await fireEvent.blur(step1, { relatedTarget: step2 });
    await fireEvent.focus(step2);
    expect(onBlurStep).not.toHaveBeenCalled();
    expect(onFocusStep).toHaveBeenCalledTimes(1);

    await fireEvent.blur(step2, { relatedTarget: null });
    expect(onBlurStep).toHaveBeenCalledTimes(1);

    // Focus add input then unmount -> cleanup emits onBlurStep
    await fireEvent.focus(addInput);
    expect(onFocusStep).toHaveBeenCalledTimes(2);
    unmount();
    expect(onBlurStep).toHaveBeenCalledTimes(2);
  });

  it('calls onBlurStep when backspacing away the last focused step even if delete mutation rejects', async () => {
    const { client } = makeMockEngine(true);
    const onFocusStep = vi.fn();
    const onBlurStep = vi.fn();
    render(ChecklistEditor, {
      props: {
        taskId: 't-last-step',
        items: [makeStep('c-only', '', false, 't-last-step', 1)],
        engineClient: client,
        onFocusStep,
        onBlurStep,
      },
    });

    const onlyStep = screen.getByTestId('checklist-step-input-c-only') as HTMLInputElement;
    await fireEvent.focus(onlyStep);
    expect(onFocusStep).toHaveBeenCalledTimes(1);

    await fireEvent.keyDown(onlyStep, { key: 'Backspace' });
    await waitFor(() => {
      expect(screen.queryByTestId('checklist-step-input-c-only')).not.toBeInTheDocument();
      expect(onBlurStep).toHaveBeenCalledTimes(1);
    });
  });

  it('flushes dirty checklist step edits on visibilitychange hidden and pagehide (respecting readOnly)', async () => {
    const { client, dispatched } = makeMockEngine();
    const { rerender, unmount } = render(ChecklistEditor, {
      props: {
        taskId: 't-hide',
        draftScope: 'u-hide',
        items: [makeStep('c-hide-1', 'Initial step', false, 't-hide', 1)],
        engineClient: client,
      },
    });

    const stepInput = screen.getByTestId('checklist-step-input-c-hide-1') as HTMLInputElement;
    await fireEvent.focus(stepInput);
    await fireEvent.input(stepInput, { target: { value: 'Flushed on hide' } });
    expect(dispatched).toHaveLength(0);

    // visibilitychange -> hidden flushes active dirty step immediately
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    await waitFor(() => {
      expect(dispatched).toContainEqual({
        type: 'upsert_checklist_item',
        item_id: 'c-hide-1',
        task_id: 't-hide',
        text: 'Flushed on hide',
        completed: false,
      });
    });
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });

    // Edit again and trigger pagehide -> flushes immediately
    dispatched.length = 0;
    await fireEvent.input(stepInput, { target: { value: 'Flushed on pagehide' } });
    window.dispatchEvent(new Event('pagehide'));
    await waitFor(() => {
      expect(dispatched).toContainEqual({
        type: 'upsert_checklist_item',
        item_id: 'c-hide-1',
        task_id: 't-hide',
        text: 'Flushed on pagehide',
        completed: false,
      });
    });

    // Under readOnly, hide/pagehide never dispatches
    dispatched.length = 0;
    await rerender({
      taskId: 't-hide',
      draftScope: 'u-hide',
      items: [makeStep('c-hide-1', 'Flushed on pagehide', false, 't-hide', 1)],
      readOnly: true,
      engineClient: client,
    });
    window.dispatchEvent(new Event('pagehide'));
    expect(dispatched).toHaveLength(0);

    unmount();
    clearAllFieldDrafts();
  });

  it('persists local-only crash-recovery drafts while typing, restores them on reload without syncing mid-edit, and clears after durable commit', async () => {
    const { client, dispatched } = makeMockEngine();
    const initialItems = [makeStep('c-rec-1', 'Persisted step', false, 't-rec', 1)];

    // 1. First session: type into step & footer without blurring (simulates crash/reload)
    const first = render(ChecklistEditor, {
      props: {
        taskId: 't-rec',
        draftScope: 'u-rec',
        items: initialItems,
        engineClient: client,
      },
    });
    const stepInput1 = screen.getByTestId('checklist-step-input-c-rec-1') as HTMLInputElement;
    const footerInput1 = screen.getByTestId('checklist-add-input') as HTMLInputElement;

    await fireEvent.focus(stepInput1);
    await fireEvent.input(stepInput1, { target: { value: 'Recovered step text' } });
    await fireEvent.input(footerInput1, { target: { value: 'Unsaved new step' } });

    // Zero engine/sync dispatches mid-edit
    expect(dispatched).toHaveLength(0);
    expect(
      loadFieldDraft(makeChecklistDraftKey('t-rec', 'c-rec-1', 'u-rec'), 'Persisted step'),
    ).toBe('Recovered step text');
    expect(loadFieldDraft(makeChecklistDraftKey('t-rec', '__new__', 'u-rec'), '')).toBe(
      'Unsaved new step',
    );
    first.unmount();

    // 2. Reload under readOnly (soft read-only): must NOT auto-save or clear stored draft
    const locked = render(ChecklistEditor, {
      props: {
        taskId: 't-rec',
        draftScope: 'u-rec',
        items: initialItems,
        readOnly: true,
        engineClient: client,
      },
    });
    expect(dispatched).toHaveLength(0);
    expect(
      loadFieldDraft(makeChecklistDraftKey('t-rec', 'c-rec-1', 'u-rec'), 'Persisted step'),
    ).toBe('Recovered step text');
    locked.unmount();

    // 3. Reload writable: restores unsaved step & footer drafts without triggering sync
    const recovered = render(ChecklistEditor, {
      props: {
        taskId: 't-rec',
        draftScope: 'u-rec',
        items: initialItems,
        engineClient: client,
      },
    });
    const stepInput2 = screen.getByTestId('checklist-step-input-c-rec-1') as HTMLInputElement;
    const footerInput2 = screen.getByTestId('checklist-add-input') as HTMLInputElement;
    expect(stepInput2.value).toBe('Recovered step text');
    expect(footerInput2.value).toBe('Unsaved new step');
    expect(dispatched).toHaveLength(0);

    // 4. Blur commits durably and clears stored draft
    await fireEvent.focus(stepInput2);
    await fireEvent.blur(stepInput2);
    await waitFor(() => {
      expect(dispatched).toContainEqual({
        type: 'upsert_checklist_item',
        item_id: 'c-rec-1',
        task_id: 't-rec',
        text: 'Recovered step text',
        completed: false,
      });
    });
    expect(
      loadFieldDraft(makeChecklistDraftKey('t-rec', 'c-rec-1', 'u-rec'), 'Persisted step'),
    ).toBeNull();

    // Enter on footer commits and clears footer draft
    await fireEvent.keyDown(footerInput2, { key: 'Enter' });
    await waitFor(() => {
      expect(
        dispatched.some(
          (a) =>
            (a as unknown as { type: string; text?: string }).type === 'upsert_checklist_item' &&
            (a as unknown as { text?: string }).text === 'Unsaved new step',
        ),
      ).toBe(true);
    });
    expect(loadFieldDraft(makeChecklistDraftKey('t-rec', '__new__', 'u-rec'), '')).toBeNull();

    recovered.unmount();
    clearAllFieldDrafts();
  });

  it('guards hide flush to live edits, deletes erased persisted steps on hide, retains footer draft on failure, recovers inline new steps, and preserves other tabs drafts and baselines on rejection', async () => {
    // 1. Untouched recovered draft must NOT auto-publish on visibilitychange/pagehide,
    //    while a locally erased persisted step DOES delete on hide.
    const { client, dispatched } = makeMockEngine();
    saveFieldDraft(
      makeChecklistDraftKey('t-guard', 'c-g1', 'u-g'),
      'Untouched recovered draft',
      'Server g1',
    );
    const guardView = render(ChecklistEditor, {
      props: {
        taskId: 't-guard',
        draftScope: 'u-g',
        items: [
          makeStep('c-g1', 'Server g1', false, 't-guard', 1),
          makeStep('c-g2', 'Erase me', false, 't-guard', 2),
        ],
        engineClient: client,
      },
    });
    const g2Input = screen.getByTestId('checklist-step-input-c-g2') as HTMLInputElement;
    await fireEvent.focus(g2Input);
    await fireEvent.input(g2Input, { target: { value: '' } });

    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    await waitFor(() => {
      expect(dispatched).toContainEqual({
        type: 'delete_checklist_item',
        item_id: 'c-g2',
      });
    });
    expect(
      dispatched.some(
        (a) =>
          (a as unknown as { type: string; item_id?: string }).type === 'upsert_checklist_item' &&
          (a as unknown as { item_id?: string }).item_id === 'c-g1',
      ),
    ).toBe(false);
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
    guardView.unmount();

    // 2. Inline new step (Enter below existing step) survives reload recovery!
    const { client: inlineClient, dispatched: inlineDispatched } = makeMockEngine();
    const inline1 = render(ChecklistEditor, {
      props: {
        taskId: 't-inline',
        draftScope: 'u-inline',
        items: [makeStep('c-in-1', 'Existing', false, 't-inline', 1)],
        engineClient: inlineClient,
      },
    });
    const in1Input = screen.getByTestId('checklist-step-input-c-in-1') as HTMLInputElement;
    await fireEvent.focus(in1Input);
    await fireEvent.keyDown(in1Input, { key: 'Enter' });
    const allInputs = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
    expect(allInputs).toHaveLength(2);
    const newInlineInput = allInputs[1]!;
    await fireEvent.input(newInlineInput, { target: { value: 'Unsaved inline step' } });
    expect(inlineDispatched).toHaveLength(0);
    inline1.unmount();

    // Reload -> unsaved inline step is recovered and commits cleanly on blur
    const inline2 = render(ChecklistEditor, {
      props: {
        taskId: 't-inline',
        draftScope: 'u-inline',
        items: [makeStep('c-in-1', 'Existing', false, 't-inline', 1)],
        engineClient: inlineClient,
      },
    });
    const recoveredInputs = screen.getAllByPlaceholderText('Step…') as HTMLInputElement[];
    expect(recoveredInputs).toHaveLength(2);
    expect(recoveredInputs[1]!.value).toBe('Unsaved inline step');
    await fireEvent.focus(recoveredInputs[1]!);
    await fireEvent.blur(recoveredInputs[1]!);
    await waitFor(() => {
      expect(
        inlineDispatched.some(
          (a) =>
            (a as unknown as { type: string; text?: string }).type === 'upsert_checklist_item' &&
            (a as unknown as { text?: string }).text === 'Unsaved inline step',
        ),
      ).toBe(true);
    });
    inline2.unmount();

    // 3. Rejected footer submit retains footer draft & does not clear it;
    //    rejected step blur with deferred remote items does NOT advance baseline to rejected text;
    //    tokenless delete never clobbers another tab's newer draft.
    const { client: failClient } = makeMockEngine(true);
    const failView = render(ChecklistEditor, {
      props: {
        taskId: 't-fail',
        draftScope: 'u-fail',
        items: [makeStep('c-f1', 'Remote v1', false, 't-fail', 1)],
        engineClient: failClient,
      },
    });
    const failFooter = screen.getByTestId('checklist-add-input') as HTMLInputElement;
    await fireEvent.input(failFooter, { target: { value: 'Will fail footer' } });
    await fireEvent.keyDown(failFooter, { key: 'Enter' });
    await waitFor(() => {
      expect(loadFieldDraft(makeChecklistDraftKey('t-fail', '__new__', 'u-fail'), '')).toBe(
        'Will fail footer',
      );
    });

    const f1Input = screen.getByTestId('checklist-step-input-c-f1') as HTMLInputElement;
    await fireEvent.focus(f1Input);
    await fireEvent.input(f1Input, { target: { value: 'Rejected edit' } });
    // Remote update arrives while focused (queued as deferredItems)
    await failView.rerender({
      taskId: 't-fail',
      draftScope: 'u-fail',
      items: [makeStep('c-f1', 'Remote v2', false, 't-fail', 1)],
      engineClient: failClient,
    });
    // Another tab overwrites storage draft token before blur
    const otherTabKey = makeChecklistDraftKey('t-fail', 'c-f1', 'u-fail');
    saveFieldDraft(otherTabKey, 'Other tab draft', 'Remote v2');
    await fireEvent.blur(f1Input);
    await waitFor(() => {
      // Other tab's draft is intact, and rejected text did NOT overwrite deferred baseline
      expect(loadFieldDraft(otherTabKey, 'Remote v2')).toBe('Other tab draft');
    });

    failView.unmount();
    clearAllFieldDrafts();
  });
});
