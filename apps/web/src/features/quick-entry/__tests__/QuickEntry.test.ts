import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type {
  DispatchResult,
  DomainAction,
  EngineClient,
  ViewSnapshot,
} from '../../../lib/engine/client';
import { viewport } from '../../../lib/ui/viewport.svelte';
import QuickEntry from '../QuickEntry.svelte';

const TODAY = '2026-11-27'; // Friday
const USER_ID = '01936c8a-0000-7000-8000-000000001001';
const PROJ_CORE_ID = '01936c8a-0000-7000-8000-000000002001';
const PROJ_BACKEND_ID = '01936c8a-0000-7000-8000-000000002002';
const AREA_WORK_ID = '01936c8a-0000-7000-8000-000000003001';
const HEADING_Q4_ID = '01936c8a-0000-7000-8000-000000004001';
const TAG_FOCUS_ID = '01936c8a-0000-7000-8000-000000005001';

function createMockSnapshot(): ViewSnapshot {
  return {
    view: 'all',
    tasks: [],
    user_task_plans: [],
    projects: [
      {
        id: PROJ_CORE_ID,
        title: 'OpenDing Core',
        notes: '',
        area_id: AREA_WORK_ID,
        planning: 'active',
        deadline: null,
        evening_intent: false,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        tag_ids: [],
        created_by: USER_ID,
        updated_by: USER_ID,
        created_at: 1,
        updated_at: 1,
      },
      {
        id: PROJ_BACKEND_ID,
        title: 'Backend',
        notes: '',
        area_id: AREA_WORK_ID,
        planning: 'active',
        deadline: null,
        evening_intent: false,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        tag_ids: [],
        created_by: USER_ID,
        updated_by: USER_ID,
        created_at: 1,
        updated_at: 1,
      },
    ],
    areas: [
      {
        id: AREA_WORK_ID,
        name: 'Work',
        tag_ids: [],
        created_by: USER_ID,
        updated_by: USER_ID,
        created_at: 1,
        updated_at: 1,
      },
    ],
    counts: {
      inbox: 0,
      today: 0,
      upcoming: 0,
      anytime: 0,
      someday: 0,
      logbook: 0,
      trash: 0,
    },
  };
}

function createMockEngine() {
  const dispatched: DomainAction[] = [];

  const engine: EngineClient = {
    init: vi.fn(async () => undefined),
    dispatch: vi.fn(async (action: DomainAction): Promise<DispatchResult> => {
      dispatched.push(action);
      return {
        op: {
          meta: {
            op_id: 'op-1',
            actor_id: USER_ID,
            actor_type: 'human',
            timestamp_ms: Date.now(),
          },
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
    queryView: vi.fn(async () => createMockSnapshot()),
    subscribe: vi.fn(() => () => undefined),
    exportJson: vi.fn(async () => '{}'),
    importJson: vi.fn(async () => ({
      tasks: 0,
      user_task_plans: 0,
      projects: 0,
      areas: 0,
      headings: 0,
      checklist_items: 0,
      tags: 0,
      reminders: 0,
      repeat_templates: 0,
      order_entries: 0,
      external_refs: 0,
      share_grants: 0,
    })),
    parseQuickEntry: vi.fn(async (input: string) => ({
      title: input,
      tags: [],
      deadline: null,
      effort_minutes: null,
      planning: null,
      evening_intent: false,
    })),
    getUserId: () => USER_ID,
    close: vi.fn(async () => undefined),
  };

  return { engine, dispatched };
}

function makePasteEvent(text: string): ClipboardEvent {
  const event = new Event('paste', { bubbles: true, cancelable: true }) as ClipboardEvent;
  Object.defineProperty(event, 'clipboardData', {
    value: {
      getData: (type: string) => (type === 'text/plain' ? text : ''),
    },
  });
  return event;
}

describe('QuickEntry v38/v58 component', () => {
  afterEach(() => {
    viewport.setForTest(1360);
  });

  it('auto-focuses title on cold open with quiet monochrome Inbox default (not highlighted blue)', () => {
    const { engine } = createMockEngine();
    const onClose = vi.fn();

    render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose,
      },
    });

    const titleInput = screen.getByTestId('qe-title') as HTMLInputElement;
    expect(document.activeElement).toBe(titleInput);
    expect(titleInput.placeholder).toBe('New To-Do');

    const destPill = screen.getByTestId('qe-dest-pill');
    expect(destPill).toHaveTextContent('Inbox');
    expect(destPill).toHaveClass('qe-dest-quiet');
    expect(destPill).not.toHaveClass('filled');

    const whenPill = screen.getByTestId('qe-when-pill');
    expect(whenPill).toHaveTextContent('When');
    expect(whenPill).not.toHaveClass('filled');

    expect(screen.queryByTestId('qe-session-chip')).not.toBeInTheDocument();
    expect(screen.queryByTestId('qe-checklist-wrap')).not.toBeInTheDocument();
  });

  it('absorbs live tokens on whitespace and supports immediate Backspace undo', async () => {
    const { engine } = createMockEngine();
    render(QuickEntry, {
      props: {
        mode: 'standalone-hud',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose: vi.fn(),
      },
    });

    const titleInput = screen.getByTestId('qe-title') as HTMLInputElement;

    // Half-typed token must NOT be absorbed
    await fireEvent.input(titleInput, { target: { value: 'Ship parser #urgent' } });
    expect(titleInput.value).toBe('Ship parser #urgent');
    expect(screen.queryByTestId('qe-tok-tag-urgent')).not.toBeInTheDocument();

    // Whitespace boundary absorbs #urgent into a whisper pill
    await fireEvent.input(titleInput, { target: { value: 'Ship parser #urgent ' } });
    expect(titleInput.value).toBe('Ship parser ');
    expect(screen.getByTestId('qe-tok-tag-urgent')).toHaveTextContent('#urgent');

    // Immediate Backspace restores raw token text and removes pill
    titleInput.setSelectionRange(titleInput.value.length, titleInput.value.length);
    await fireEvent.keyDown(titleInput, { key: 'Backspace' });
    expect(titleInput.value).toBe('Ship parser #urgent');
    expect(screen.queryByTestId('qe-tok-tag-urgent')).not.toBeInTheDocument();

    // Absorb @project, tonight, !dec 2, ~1h30m, #core
    await fireEvent.input(titleInput, {
      target: { value: 'Ship parser @backend tonight !dec 2 ~1h30m #core ' },
    });
    expect(titleInput.value).toBe('Ship parser ');
    expect(screen.getByTestId('qe-dest-pill')).toHaveTextContent('Backend');
    expect(screen.getByTestId('qe-when-pill')).toHaveTextContent('This Evening');
    expect(screen.getByTestId('qe-when-pill')).toHaveClass('filled');
    expect(screen.getByTestId('qe-tok-dl')).toHaveTextContent('Dec 2');
    expect(screen.getByTestId('qe-tok-mins')).toHaveTextContent('1h 30m');
    expect(screen.getByTestId('qe-tok-tag-core')).toHaveTextContent('#core');
  });

  it('preserves URLs with #anchor without falsely absorbing tags', async () => {
    const { engine } = createMockEngine();
    render(QuickEntry, {
      props: {
        mode: 'standalone-hud',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose: vi.fn(),
      },
    });

    const titleInput = screen.getByTestId('qe-title') as HTMLInputElement;
    await fireEvent.input(titleInput, {
      target: { value: 'Read https://example.com/docs#section-2 ' },
    });

    expect(titleInput.value).toBe('Read https://example.com/docs#section-2 ');
    expect(screen.queryByTestId('qe-tok-tag-section-2')).not.toBeInTheDocument();
  });

  it('deduplicates Deadline, Effort, Link, and Tag ghost triggers once set and restores on clear', async () => {
    const { engine } = createMockEngine();
    render(QuickEntry, {
      props: {
        mode: 'standalone-hud',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose: vi.fn(),
      },
    });

    // Initially all 4 deduplicatable ghost triggers exist
    expect(screen.getByTestId('qe-btn-dl')).toBeInTheDocument();
    expect(screen.getByTestId('qe-btn-tags')).toBeInTheDocument();
    expect(screen.getByTestId('qe-btn-effort')).toBeInTheDocument();
    expect(screen.getByTestId('qe-btn-link')).toBeInTheDocument();

    // Absorb deadline, effort, and tag via shorthand
    const titleInput = screen.getByTestId('qe-title') as HTMLInputElement;
    await fireEvent.input(titleInput, { target: { value: 'Audit !fri ~20m #security ' } });

    expect(screen.queryByTestId('qe-btn-dl')).not.toBeInTheDocument();
    expect(screen.queryByTestId('qe-btn-tags')).not.toBeInTheDocument();
    expect(screen.queryByTestId('qe-btn-effort')).not.toBeInTheDocument();

    // Attach link via LinkPicker (also verifies javascript: and data: are rejected)
    await fireEvent.click(screen.getByTestId('qe-btn-link'));
    const linkInput = screen.getByTestId('qe-link-input') as HTMLInputElement;

    await fireEvent.input(linkInput, { target: { value: 'javascript:alert(1)' } });
    await fireEvent.click(screen.getByTestId('qe-link-apply'));
    expect(screen.getByTestId('qe-link-error')).toBeInTheDocument();
    expect(screen.queryByTestId('qe-tok-link')).not.toBeInTheDocument();

    await fireEvent.input(linkInput, { target: { value: 'data:text/html,hi' } });
    await fireEvent.click(screen.getByTestId('qe-link-apply'));
    expect(screen.getByTestId('qe-link-error')).toBeInTheDocument();

    await fireEvent.input(linkInput, { target: { value: 'https://opending.app/spec#v58' } });
    await fireEvent.click(screen.getByTestId('qe-link-apply'));
    expect(screen.getByTestId('qe-tok-link')).toHaveTextContent('opending.app');
    expect(screen.queryByTestId('qe-btn-link')).not.toBeInTheDocument();

    // Clearing whisper tokens restores each ghost trigger
    await fireEvent.click(screen.getByTestId('qe-clear-dl'));
    await fireEvent.click(screen.getByTestId('qe-clear-mins'));
    await fireEvent.click(screen.getByTestId('qe-clear-link'));
    await fireEvent.click(screen.getByTestId('qe-rm-tag-security'));

    expect(screen.getByTestId('qe-btn-dl')).toBeInTheDocument();
    expect(screen.getByTestId('qe-btn-tags')).toBeInTheDocument();
    expect(screen.getByTestId('qe-btn-effort')).toBeInTheDocument();
    expect(screen.getByTestId('qe-btn-link')).toBeInTheDocument();
  });

  it('handles multi-line paste burst in both Create N to-dos and As checklist modes', async () => {
    const { engine, dispatched } = createMockEngine();
    const onClose = vi.fn();
    const onCommitted = vi.fn();

    // Mode 1: Create N to-dos
    const first = render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose,
        onCommitted,
      },
    });

    const titleInput = screen.getByTestId('qe-title') as HTMLInputElement;
    titleInput.dispatchEvent(
      makePasteEvent('- Buy coffee\n* Prep demo\n• Review PR\n[ ] Ship tests\n1. Celebrate'),
    );

    await waitFor(() => {
      expect(screen.getByTestId('qe-burst-bar')).toBeInTheDocument();
    });
    expect(screen.getByTestId('qe-burst-label')).toHaveTextContent('Pasted 5 items');
    expect(screen.getByTestId('qe-burst-create')).toHaveTextContent('Create 5 to-dos');

    await fireEvent.click(screen.getByTestId('qe-burst-create'));

    await waitFor(() => {
      expect(onCommitted).toHaveBeenCalledWith(5);
    });
    const createdTitles = dispatched
      .filter((a) => a.type === 'create_task')
      .map((a) => a.title);
    expect(createdTitles).toEqual([
      'Buy coffee',
      'Prep demo',
      'Review PR',
      'Ship tests',
      'Celebrate',
    ]);
    expect(onClose).toHaveBeenCalledTimes(1);

    first.unmount();

    // Mode 2: As checklist
    const { engine: engine2 } = createMockEngine();
    render(QuickEntry, {
      props: {
        mode: 'modal',
        engine: engine2,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose: vi.fn(),
      },
    });

    const titleInput2 = screen.getByTestId('qe-title') as HTMLInputElement;
    titleInput2.dispatchEvent(makePasteEvent('Launch checklist\n- Verify WASM\n- Run Playwright\n1. Tag release'));

    await waitFor(() => {
      expect(screen.getByTestId('qe-burst-bar')).toBeInTheDocument();
    });

    await fireEvent.click(screen.getByTestId('qe-burst-checklist'));

    expect(titleInput2.value).toBe('Launch checklist');
    expect(screen.queryByTestId('qe-burst-bar')).not.toBeInTheDocument();
    expect(screen.getByTestId('qe-checklist-wrap')).toBeInTheDocument();
    expect((screen.getByTestId('qe-cl-input-0') as HTMLInputElement).value).toBe('Verify WASM');
    expect((screen.getByTestId('qe-cl-input-1') as HTMLInputElement).value).toBe('Run Playwright');
    expect((screen.getByTestId('qe-cl-input-2') as HTMLInputElement).value).toBe('Tag release');

    // Committing As checklist persists serialized checklist steps in task notes
    await fireEvent.input(screen.getByTestId('qe-notes'), { target: { value: 'Pre-flight' } });
    await fireEvent.click(screen.getByTestId('qe-save'));

    await waitFor(() => {
      expect(engine2.dispatch).toHaveBeenCalled();
    });
    const dispatched2 = (engine2.dispatch as ReturnType<typeof vi.fn>).mock.calls.map(
      (call) => call[0] as DomainAction,
    );
    const checklistTask = dispatched2.find((a) => a.type === 'create_task');
    expect(checklistTask).toMatchObject({
      type: 'create_task',
      title: 'Launch checklist',
      notes: 'Pre-flight\n\n- [ ] Verify WASM\n- [ ] Run Playwright\n- [ ] Tag release',
    });
  });

  it('strips unsafe javascript:/data: URLs from initialContext and obfuscated LinkPicker input', async () => {
    const { engine, dispatched } = createMockEngine();
    render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        initialContext: {
          title: 'Sanitize link',
          sourceUrl: 'java\tscript:alert(1)',
        },
        onClose: vi.fn(),
      },
    });

    expect(screen.queryByTestId('qe-tok-link')).not.toBeInTheDocument();
    expect(screen.getByTestId('qe-btn-link')).toBeInTheDocument();

    await fireEvent.click(screen.getByTestId('qe-btn-link'));
    const linkInput = screen.getByTestId('qe-link-input') as HTMLInputElement;
    await fireEvent.input(linkInput, { target: { value: 'java\tscript:alert(1)' } });
    await fireEvent.click(screen.getByTestId('qe-link-apply'));
    expect(screen.getByTestId('qe-link-error')).toBeInTheDocument();
    await fireEvent.keyDown(document, { key: 'Escape' });

    await fireEvent.click(screen.getByTestId('qe-save'));
    await waitFor(() => {
      expect(dispatched.some((a) => a.type === 'create_task')).toBe(true);
    });
    const created = dispatched.find((a) => a.type === 'create_task');
    expect(created).toMatchObject({
      type: 'create_task',
      title: 'Sanitize link',
      source_url: null,
    });
  });

  it('supports rapid capture of 5 tasks via + Next / Cmd+Enter keeping title focused', async () => {
    const { engine, dispatched } = createMockEngine();
    const onClose = vi.fn();
    const onCommitted = vi.fn();

    render(QuickEntry, {
      props: {
        mode: 'standalone-hud',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose,
        onCommitted,
      },
    });

    const titleInput = screen.getByTestId('qe-title') as HTMLInputElement;
    const nextBtn = screen.getByTestId('qe-save-next');

    for (let i = 1; i <= 5; i++) {
      await fireEvent.input(titleInput, { target: { value: `Burst task ${i} ~15m ` } });
      if (i % 2 === 1) {
        await fireEvent.click(nextBtn);
      } else {
        await fireEvent.keyDown(screen.getByTestId('qe-card'), {
          key: 'Enter',
          metaKey: true,
        });
      }

      await waitFor(() => {
        expect(screen.getByTestId('qe-session-chip')).toHaveTextContent(`✓ ${i} captured`);
      });

      expect(titleInput.value).toBe('');
      expect(screen.queryByTestId('qe-tok-mins')).not.toBeInTheDocument();
      expect(document.activeElement).toBe(titleInput);
    }

    expect(onClose).not.toHaveBeenCalled();
    expect(onCommitted).toHaveBeenCalledTimes(5);
    const createdTasks = dispatched.filter((a) => a.type === 'create_task');
    expect(createdTasks).toHaveLength(5);
    expect(createdTasks.map((t) => t.title)).toEqual([
      'Burst task 1',
      'Burst task 2',
      'Burst task 3',
      'Burst task 4',
      'Burst task 5',
    ]);
  });

  it('supports on-demand checklist via Shift+Cmd+C, Enter add, and Backspace remove', async () => {
    const { engine } = createMockEngine();
    render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose: vi.fn(),
      },
    });

    expect(screen.queryByTestId('qe-checklist-wrap')).not.toBeInTheDocument();

    // Press Shift+Cmd+C
    await fireEvent.keyDown(screen.getByTestId('qe-card'), {
      key: 'c',
      metaKey: true,
      shiftKey: true,
    });

    const step0 = screen.getByTestId('qe-cl-input-0') as HTMLInputElement;
    expect(document.activeElement).toBe(step0);

    await fireEvent.input(step0, { target: { value: 'First step' } });
    await fireEvent.keyDown(step0, { key: 'Enter' });

    const step1 = screen.getByTestId('qe-cl-input-1') as HTMLInputElement;
    expect(document.activeElement).toBe(step1);

    // Backspace on empty step removes it and focuses previous step
    await fireEvent.keyDown(step1, { key: 'Backspace' });
    expect(screen.queryByTestId('qe-cl-input-1')).not.toBeInTheDocument();
    expect(document.activeElement).toBe(step0);
  });

  it('opens sub-pickers in FloatingSurface and dismisses LIFO on Esc before closing Quick Entry', async () => {
    const { engine } = createMockEngine();
    const onClose = vi.fn();

    render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        headings: [{ id: HEADING_Q4_ID, project_id: PROJ_CORE_ID, title: 'Q4 Polish' }],
        tags: [{ id: TAG_FOCUS_ID, name: 'focus' }],
        onClose,
      },
    });

    // Open Destination picker & select a project heading
    await fireEvent.click(screen.getByTestId('qe-dest-pill'));
    expect(screen.getByTestId('qe-pop-dest')).toBeInTheDocument();
    await fireEvent.click(screen.getByTestId(`qe-dest-opt-head:${PROJ_CORE_ID}:${HEADING_Q4_ID}`));
    expect(screen.getByTestId('qe-dest-pill')).toHaveTextContent('OpenDing Core › Q4 Polish');

    // Open When picker -> Esc closes ONLY the picker first
    await fireEvent.click(screen.getByTestId('qe-when-pill'));
    expect(screen.getByTestId('qe-pop-when')).toBeInTheDocument();
    expect(screen.getByTestId('qe-mini-cal')).toBeInTheDocument();

    await fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByTestId('qe-pop-when')).not.toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();

    // Second Esc closes Quick Entry cleanly
    await fireEvent.keyDown(window, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('closes only an open sub-picker on modal backdrop pointerdown, then closes modal on second click', async () => {
    const { engine } = createMockEngine();
    const onClose = vi.fn();

    render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose,
      },
    });

    await fireEvent.click(screen.getByTestId('qe-when-pill'));
    expect(screen.getByTestId('qe-pop-when')).toBeInTheDocument();

    // First backdrop pointerdown closes only the open popover, keeping the modal open
    const backdrop = screen.getByTestId('qe-backdrop');
    await fireEvent.pointerDown(backdrop);
    expect(screen.queryByTestId('qe-pop-when')).not.toBeInTheDocument();
    expect(onClose).not.toHaveBeenCalled();

    // Second backdrop pointerdown (after microtask) dismisses the modal
    await fireEvent.pointerDown(backdrop);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('preserves mid-title caret position on token absorption and requires non-empty title for Save/+Next', async () => {
    const { engine } = createMockEngine();

    render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose: vi.fn(),
      },
    });

    const titleInput = screen.getByTestId('qe-title') as HTMLInputElement;
    titleInput.value = 'Ship #core parser';
    titleInput.setSelectionRange(11, 11); // right after "#core "
    await fireEvent.input(titleInput);

    expect(titleInput.value).toBe('Ship parser');
    expect(titleInput.selectionStart).toBe(5);
    expect(titleInput.selectionEnd).toBe(5);

    // Paste burst then clear title -> Save/+Next disabled while Create N to-dos stays enabled
    titleInput.dispatchEvent(makePasteEvent('- Item 1\n- Item 2'));
    await waitFor(() => {
      expect(screen.getByTestId('qe-burst-bar')).toBeInTheDocument();
    });
    await fireEvent.input(titleInput, { target: { value: '   ' } });
    expect(screen.getByTestId('qe-save')).toBeDisabled();
    expect(screen.getByTestId('qe-save-next')).toBeDisabled();
    expect(screen.getByTestId('qe-burst-create')).not.toBeDisabled();
  });
});
