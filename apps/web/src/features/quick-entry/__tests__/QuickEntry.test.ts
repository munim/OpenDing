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
import { buildQuickEntryContextForRoute, sanitizeSingleLineTitle } from '../context';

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

  it.each(['modal', 'mobile-sheet'] as const)('cycles focus in %s and restores the opener', async (mode) => {
    const opener = document.body.appendChild(document.createElement('button'));
    opener.focus();
    try {
      const { engine } = createMockEngine();
      const { unmount } = render(QuickEntry, {
        props: { mode, engine, snapshot: createMockSnapshot(), todayIso: TODAY, onClose: vi.fn() },
      });
      const title = screen.getByTestId('qe-title');
      const save = screen.getByTestId('qe-save');
      expect(title).toHaveFocus();
      await fireEvent.input(title, { target: { value: 'Plan tomorrow' } });
      await fireEvent.keyDown(title, { key: 'Tab', shiftKey: true });
      expect(save).toHaveFocus();
      await fireEvent.keyDown(save, { key: 'Tab' });
      expect(title).toHaveFocus();
      unmount();
      expect(opener).toHaveFocus();
    } finally {
      opener.remove();
    }
  });

  it('keeps focus, draft and opener when switching between dialog and sheet', async () => {
    const opener = document.body.appendChild(document.createElement('button'));
    opener.focus();
    const { engine } = createMockEngine();
    const { rerender, unmount } = render(QuickEntry, {
      props: { mode: 'modal', engine, snapshot: createMockSnapshot(), todayIso: TODAY, onClose: vi.fn() },
    });
    try {
      const title = screen.getByTestId('qe-title');
      const save = screen.getByTestId('qe-save');
      await fireEvent.input(title, { target: { value: 'Plan tomorrow' } });
      await fireEvent.keyDown(title, { key: 'Tab', shiftKey: true });
      expect(save).toHaveFocus();

      await rerender({ mode: 'mobile-sheet' });
      expect(screen.getByTestId('qe-card')).toHaveAttribute('data-qe-mode', 'mobile-sheet');
      expect(save).toHaveFocus();
      await fireEvent.keyDown(save, { key: 'Tab' });
      expect(title).toHaveFocus();
      expect(title).toHaveValue('Plan tomorrow');

      await rerender({ mode: 'modal' });
      expect(title).toHaveFocus();
      unmount();
      expect(opener).toHaveFocus();
    } finally {
      opener.remove();
    }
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

  it('renders wrapping auto-growing title textarea and resets height on clear and Save & Next', async () => {
    const { engine, dispatched } = createMockEngine();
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

    const titleEl = screen.getByTestId('qe-title') as HTMLTextAreaElement;
    expect(titleEl.tagName).toBe('TEXTAREA');
    expect(titleEl.rows).toBe(1);
    expect(titleEl.classList.contains('qe-title')).toBe(true);

    // Simulate multi-line wrapped scrollHeight growth
    let mockScrollHeight = 76;
    Object.defineProperty(titleEl, 'scrollHeight', {
      configurable: true,
      get: () => mockScrollHeight,
    });

    const longTitle =
      'Review and finalize the cross-platform synchronization architecture document with security review notes';
    await fireEvent.input(titleEl, { target: { value: longTitle } });
    expect(titleEl.style.height).toBe('76px');
    expect(titleEl.style.overflowY).toBe('hidden');

    // Clamp to max height (180px) with vertical overflow when very tall
    mockScrollHeight = 260;
    await fireEvent.input(titleEl, { target: { value: `${longTitle} ${longTitle}` } });
    expect(titleEl.style.height).toBe('180px');
    expect(titleEl.style.overflowY).toBe('auto');

    // Cmd+Enter (+ Next) saves and cleanly resets textarea height back to 1 row
    await fireEvent.keyDown(screen.getByTestId('qe-card'), {
      key: 'Enter',
      metaKey: true,
    });

    await waitFor(() => {
      expect(dispatched.some((a) => a.type === 'create_task')).toBe(true);
    });
    expect(onClose).not.toHaveBeenCalled();
    expect(titleEl.value).toBe('');
    expect(titleEl.style.height).toBe('');
    expect(titleEl.style.overflowY).toBe('hidden');
  });

  it('saves on Enter without inserting newline, respects IME isComposing, and moves to notes on Shift+Enter', async () => {
    const { engine, dispatched } = createMockEngine();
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

    const titleEl = screen.getByTestId('qe-title') as HTMLTextAreaElement;
    const notesEl = screen.getByTestId('qe-notes') as HTMLTextAreaElement;
    await fireEvent.input(titleEl, { target: { value: '日本語タスク' } });

    // IME composition Enter must NOT submit or close
    await fireEvent.keyDown(titleEl, { key: 'Enter', isComposing: true });
    expect(dispatched).toHaveLength(0);
    expect(onClose).not.toHaveBeenCalled();

    // Shift+Enter prevents newline and focuses notes without submitting
    const shiftEnter = new KeyboardEvent('keydown', {
      key: 'Enter',
      shiftKey: true,
      bubbles: true,
      cancelable: true,
    });
    titleEl.dispatchEvent(shiftEnter);
    expect(shiftEnter.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(notesEl);
    expect(dispatched).toHaveLength(0);

    // Plain Enter prevents default newline, submits, and closes
    titleEl.focus();
    const plainEnter = new KeyboardEvent('keydown', {
      key: 'Enter',
      bubbles: true,
      cancelable: true,
    });
    titleEl.dispatchEvent(plainEnter);
    expect(plainEnter.defaultPrevented).toBe(true);

    await waitFor(() => {
      expect(onClose).toHaveBeenCalledTimes(1);
    });
    const created = dispatched.find((a) => a.type === 'create_task');
    expect(created).toMatchObject({
      type: 'create_task',
      title: '日本語タスク',
    });
  });

  it('normalizes pasted and direct multi-line title newlines into single spaces without breaking submission', async () => {
    const { engine, dispatched } = createMockEngine();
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

    const titleEl = screen.getByTestId('qe-title') as HTMLTextAreaElement;

    // Single-line paste with surrounding newlines strips newlines cleanly
    await fireEvent(titleEl, makePasteEvent('\n  Ship release notes  \n\n'));
    expect(titleEl.value).toBe('Ship release notes');
    expect(screen.queryByTestId('qe-burst-bar')).not.toBeInTheDocument();

    // Direct multi-line input normalizes newlines into single spaces
    await fireEvent.input(titleEl, {
      target: { value: 'Draft Q4 roadmap\nwith platform team\r\nfor review' },
    });
    expect(titleEl.value).toBe('Draft Q4 roadmap with platform team for review');

    await fireEvent.keyDown(titleEl, { key: 'Enter' });
    await waitFor(() => {
      expect(onClose).toHaveBeenCalledTimes(1);
    });
    const created = dispatched.find((a) => a.type === 'create_task');
    expect(created).toMatchObject({
      type: 'create_task',
      title: 'Draft Q4 roadmap with platform team for review',
    });
  });

  it('pre-populates destination, schedule, and tags from initialContext and preserves them on + Next', async () => {
    const { engine, dispatched } = createMockEngine();

    const { rerender } = render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        headings: [{ id: HEADING_Q4_ID, project_id: PROJ_CORE_ID, title: 'Q4 Polish' }],
        tags: [{ id: TAG_FOCUS_ID, name: 'focus' }],
        initialContext: {
          projectId: PROJ_CORE_ID,
          headingId: HEADING_Q4_ID,
          when: 'evening',
          tagIds: [TAG_FOCUS_ID],
        },
        onClose: vi.fn(),
      },
    });

    expect(screen.getByTestId('qe-dest-pill')).toHaveTextContent('OpenDing Core › Q4 Polish');
    expect(screen.getByTestId('qe-when-pill')).toHaveTextContent('This Evening');
    expect(screen.getByTestId('qe-when-pill')).toHaveClass('filled');
    expect(screen.getByTestId('qe-when-pill')).toHaveClass('evening');
    expect(screen.getByTestId('qe-tok-tag-focus')).toHaveTextContent('#focus');

    // Submit with + Next (Ctrl+Enter) and verify context defaults persist for next task
    const titleEl = screen.getByTestId('qe-title') as HTMLTextAreaElement;
    await fireEvent.input(titleEl, { target: { value: 'First contextual task' } });
    await fireEvent.keyDown(screen.getByTestId('qe-card'), { key: 'Enter', ctrlKey: true });

    await waitFor(() => {
      expect(screen.getByTestId('qe-session-chip')).toHaveTextContent('✓ 1 captured');
    });

    expect(titleEl.value).toBe('');
    expect(screen.getByTestId('qe-dest-pill')).toHaveTextContent('OpenDing Core › Q4 Polish');
    expect(screen.getByTestId('qe-when-pill')).toHaveTextContent('This Evening');
    expect(screen.getByTestId('qe-tok-tag-focus')).toHaveTextContent('#focus');

    const firstCreate = dispatched.find((a) => a.type === 'create_task');
    expect(firstCreate).toMatchObject({
      type: 'create_task',
      title: 'First contextual task',
      parent: { project: { project_id: PROJ_CORE_ID, heading_id: HEADING_Q4_ID } },
      tag_ids: [TAG_FOCUS_ID],
      processing: 'processed',
    });
    const firstPlan = dispatched.find((a) => a.type === 'assign_personal_plan');
    expect(firstPlan).toMatchObject({
      type: 'assign_personal_plan',
      planning: { scheduled: TODAY },
      evening_intent: true,
    });

    // Updating initialContext reactively re-initializes draft cleanly
    await rerender({
      mode: 'modal',
      engine,
      snapshot: createMockSnapshot(),
      todayIso: TODAY,
      headings: [{ id: HEADING_Q4_ID, project_id: PROJ_CORE_ID, title: 'Q4 Polish' }],
      tags: [{ id: TAG_FOCUS_ID, name: 'focus' }],
      initialContext: {
        areaId: AREA_WORK_ID,
        when: 'someday',
      },
      onClose: vi.fn(),
    });

    expect(screen.getByTestId('qe-dest-pill')).toHaveTextContent('Work');
    expect(screen.getByTestId('qe-when-pill')).toHaveTextContent('Someday');
    expect(screen.queryByTestId('qe-tok-tag-focus')).not.toBeInTheDocument();
  });

  it('preserves user draft when tags or todayIso update and prevents newline on Alt+Enter / Cmd+Shift+Enter', async () => {
    const { engine, dispatched } = createMockEngine();
    const onClose = vi.fn();
    const initialContext = {
      when: 'today' as const,
      tagIds: [TAG_FOCUS_ID],
    };

    const { rerender } = render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        tags: [{ id: TAG_FOCUS_ID, name: 'focus' }],
        initialContext,
        onClose,
      },
    });

    const titleEl = screen.getByTestId('qe-title') as HTMLTextAreaElement;
    const notesEl = screen.getByTestId('qe-notes') as HTMLTextAreaElement;
    await fireEvent.input(titleEl, { target: { value: 'Keep my draft title' } });
    await fireEvent.input(notesEl, { target: { value: 'Keep my draft notes' } });

    // Background tags refresh (even renaming the referenced tag) must NOT wipe the draft
    await rerender({
      mode: 'modal',
      engine,
      snapshot: createMockSnapshot(),
      todayIso: TODAY,
      tags: [
        { id: TAG_FOCUS_ID, name: 'focus-updated' },
        { id: '01936c8a-0000-7000-8000-000000005002', name: 'extra' },
      ],
      initialContext,
      onClose,
    });

    expect(titleEl.value).toBe('Keep my draft title');
    expect(notesEl.value).toBe('Keep my draft notes');

    // Midnight todayIso rollover while initialContext specifies 'today' must NOT wipe the draft
    await rerender({
      mode: 'modal',
      engine,
      snapshot: createMockSnapshot(),
      todayIso: '2026-11-28',
      tags: [
        { id: TAG_FOCUS_ID, name: 'focus-updated' },
        { id: '01936c8a-0000-7000-8000-000000005002', name: 'extra' },
      ],
      initialContext,
      onClose,
    });

    expect(titleEl.value).toBe('Keep my draft title');
    expect(notesEl.value).toBe('Keep my draft notes');

    // Alt+Enter prevents newline insertion without committing
    const altEnter = new KeyboardEvent('keydown', {
      key: 'Enter',
      altKey: true,
      bubbles: true,
      cancelable: true,
    });
    titleEl.dispatchEvent(altEnter);
    expect(altEnter.defaultPrevented).toBe(true);
    expect(dispatched).toHaveLength(0);
    expect(onClose).not.toHaveBeenCalled();

    // Cmd+Shift+Enter prevents newline insertion without committing
    const cmdShiftEnter = new KeyboardEvent('keydown', {
      key: 'Enter',
      metaKey: true,
      shiftKey: true,
      bubbles: true,
      cancelable: true,
    });
    titleEl.dispatchEvent(cmdShiftEnter);
    expect(cmdShiftEnter.defaultPrevented).toBe(true);
    expect(dispatched).toHaveLength(0);
    expect(onClose).not.toHaveBeenCalled();
  });

  it('omits footer shortcut strip, keeps toolbar shortcut tooltips, and renders decorative button keycaps', () => {
    const { engine } = createMockEngine();
    const { container } = render(QuickEntry, {
      props: {
        mode: 'modal',
        engine,
        snapshot: createMockSnapshot(),
        todayIso: TODAY,
        onClose: vi.fn(),
      },
    });

    // Legacy .qe-kbd-hint footer strip is completely removed
    expect(container.querySelector('.qe-kbd-hint')).toBeNull();

    // All 7 toolbar buttons retain hover tooltips documenting their keyboard shortcuts
    expect(screen.getByTestId('qe-when-pill')).toHaveAttribute('title', expect.stringContaining('⌘S'));
    expect(screen.getByTestId('qe-dest-pill')).toHaveAttribute('title', expect.stringContaining('⇧⌘M'));
    expect(screen.getByTestId('qe-btn-dl')).toHaveAttribute('title', expect.stringContaining('⇧⌘D'));
    expect(screen.getByTestId('qe-btn-checklist')).toHaveAttribute('title', expect.stringContaining('⇧⌘C'));
    expect(screen.getByTestId('qe-btn-tags')).toHaveAttribute('title', expect.stringContaining('⇧⌘T'));
    expect(screen.getByTestId('qe-btn-effort')).toHaveAttribute('title', expect.stringContaining('⇧⌘E'));
    expect(screen.getByTestId('qe-btn-link')).toHaveAttribute('title', expect.stringContaining('⇧⌘L'));

    // Primary footer buttons render aria-hidden keycap glyphs without polluting accessible names
    const nextBtn = screen.getByRole('button', { name: '+ Next' });
    const saveBtn = screen.getByRole('button', { name: 'Save' });
    expect(nextBtn).toBe(screen.getByTestId('qe-save-next'));
    expect(saveBtn).toBe(screen.getByTestId('qe-save'));

    const nextKeycap = nextBtn.querySelector('.qe-btn-kbd');
    const saveKeycap = saveBtn.querySelector('.qe-btn-kbd');
    expect(nextKeycap).not.toBeNull();
    expect(nextKeycap).toHaveAttribute('aria-hidden', 'true');
    expect(nextKeycap).toHaveTextContent('⌘↵');

    expect(saveKeycap).not.toBeNull();
    expect(saveKeycap).toHaveAttribute('aria-hidden', 'true');
    expect(saveKeycap).toHaveTextContent('↵');
  });
});

describe('buildQuickEntryContextForRoute & sanitizeSingleLineTitle', () => {
  it('maps active routes to context-aware destination, schedule, and tags', () => {
    expect(buildQuickEntryContextForRoute({ kind: 'inbox' })).toEqual({ defaultDest: 'inbox' });

    expect(buildQuickEntryContextForRoute({ kind: 'today' })).toMatchObject({
      defaultDest: 'inbox',
      when: 'today',
      inToday: true,
    });

    expect(buildQuickEntryContextForRoute({ kind: 'today' }, { evening: true })).toMatchObject({
      defaultDest: 'inbox',
      when: 'evening',
      inToday: true,
      evening: true,
    });

    expect(buildQuickEntryContextForRoute({ kind: 'tomorrow' }, { todayIso: TODAY })).toEqual({
      defaultDest: 'inbox',
      when: '2026-11-28',
    });

    expect(
      buildQuickEntryContextForRoute({ kind: 'upcoming' }, { scheduledDate: '2026-12-05' }),
    ).toEqual({
      defaultDest: 'inbox',
      when: '2026-12-05',
    });

    expect(buildQuickEntryContextForRoute({ kind: 'anytime' })).toEqual({
      defaultDest: 'inbox',
      when: 'anytime',
    });

    expect(buildQuickEntryContextForRoute({ kind: 'someday' })).toEqual({
      defaultDest: 'inbox',
      when: 'someday',
    });

    expect(
      buildQuickEntryContextForRoute(
        { kind: 'project', id: PROJ_CORE_ID },
        { headingId: HEADING_Q4_ID },
      ),
    ).toEqual({
      defaultDest: { projectId: PROJ_CORE_ID, headingId: HEADING_Q4_ID },
      projectId: PROJ_CORE_ID,
      headingId: HEADING_Q4_ID,
    });

    expect(buildQuickEntryContextForRoute({ kind: 'area', id: AREA_WORK_ID })).toEqual({
      defaultDest: { areaId: AREA_WORK_ID },
      areaId: AREA_WORK_ID,
    });

    expect(
      buildQuickEntryContextForRoute(
        { kind: 'global-tag', tag: 'Focus' },
        { knownTags: [{ id: TAG_FOCUS_ID, name: 'focus' }] },
      ),
    ).toEqual({
      defaultDest: 'inbox',
      tagIds: [TAG_FOCUS_ID],
      tags: ['focus'],
    });

    expect(buildQuickEntryContextForRoute({ kind: 'logbook' })).toEqual({ defaultDest: 'inbox' });
    expect(buildQuickEntryContextForRoute({ kind: 'trash' })).toEqual({ defaultDest: 'inbox' });
  });

  it('normalizes CR/LF line breaks into single spaces cleanly', () => {
    expect(sanitizeSingleLineTitle('Single line')).toBe('Single line');
    expect(sanitizeSingleLineTitle('Line one\nLine two\r\nLine three')).toBe(
      'Line one Line two Line three',
    );
    expect(sanitizeSingleLineTitle('\n  Trimmed outer breaks  \n\n')).toBe(
      'Trimmed outer breaks',
    );
  });
});
