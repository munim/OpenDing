import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick, type ComponentProps } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { clearFieldDraft, loadFieldDraft, makeDraftKey, saveFieldDraft } from '../../../lib/drafts';
import type { Area, Project, Task, UserTaskPlan } from '../../../lib/engine/client';
import { overdueStyle } from '../../../lib/ui/overdueStyle.svelte';
import type { TagEntity, TaskRowContext } from '../../views/model';
import MobileBatchDock from '../MobileBatchDock.svelte';
import MobileSearchSheet from '../MobileSearchSheet.svelte';
import MobileSelectBanner from '../MobileSelectBanner.svelte';
import MobileTaskEditor from '../MobileTaskEditor.svelte';
import MobileTaskRow from '../MobileTaskRow.svelte';
import MobileUpcomingStrip from '../MobileUpcomingStrip.svelte';
import SwipeWhenStrip from '../SwipeWhenStrip.svelte';

const TODAY = '2026-11-27';

function makeTask(overrides: Partial<Task> = {}): Task {
  return {
    id: overrides.id ?? 'task-1',
    title: overrides.title ?? 'Draft mobile gesture specs',
    notes: overrides.notes ?? '',
    processing: overrides.processing ?? 'processed',
    parent: overrides.parent ?? null,
    deadline: overrides.deadline ?? null,
    effort_minutes: overrides.effort_minutes ?? null,
    lifecycle: overrides.lifecycle ?? { status: 'open' },
    logged_at: overrides.logged_at ?? null,
    trashed_at: overrides.trashed_at ?? null,
    assignee_id: null,
    created_by: 'u1',
    updated_by: 'u1',
    completed_by: null,
    repeat_occurrence: null,
    source_url: null,
    tag_ids: overrides.tag_ids ?? [],
    created_at: 1000,
    updated_at: 1000,
  };
}

function makePlan(taskId: string, overrides: Partial<UserTaskPlan> = {}): UserTaskPlan {
  return {
    user_id: 'u1',
    task_id: taskId,
    planning: overrides.planning ?? { scheduled: TODAY },
    evening_intent: overrides.evening_intent ?? false,
    today_order: null,
    updated_at: 1000,
  };
}

function makeContext(task: Task, plan?: UserTaskPlan): TaskRowContext {
  return {
    task,
    plan,
    tags: [],
    isEvening: Boolean(plan?.evening_intent),
    isOverdue: false,
    isToday: true,
    showProjectBadge: false,
  };
}

function renderMobileEditor(overrides: Partial<ComponentProps<typeof MobileTaskEditor>> = {}) {
  return render(MobileTaskEditor, {
    props: {
      task: makeTask(),
      todayIso: TODAY,
      allTags: [],
      projects: [],
      areas: [],
      headings: [],
      onSaveContent: vi.fn(),
      onToggleComplete: vi.fn(),
      onSelectWhen: vi.fn(),
      onClearWhen: vi.fn(),
      onSelectDeadline: vi.fn(),
      onMoveTask: vi.fn(),
      onCreateProjectAndMove: vi.fn(),
      onToggleTag: vi.fn(),
      onCreateAndAttachTag: vi.fn(),
      onSetEffort: vi.fn(),
      onSetReminder: vi.fn(),
      onSaveRepeat: vi.fn(),
      onDuplicate: vi.fn(),
      onConvertToProject: vi.fn(),
      onToggleCancel: vi.fn(),
      onTrash: vi.fn(),
      onClose: vi.fn(),
      ...overrides,
    },
  });
}

describe('M1-11 Mobile Interactions components', () => {
  afterEach(() => {
    cleanup();
    document.body.innerHTML = '';
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('SwipeWhenStrip schedules Today, Evening, Tomorrow, Someday, and NL input', async () => {
    const onSchedule = vi.fn();
    const onClose = vi.fn();

    render(SwipeWhenStrip, {
      props: { taskId: 't-1', todayIso: TODAY, onSchedule, onClose },
    });

    await fireEvent.click(screen.getByTestId('swipe-when-evening'));
    expect(onSchedule).toHaveBeenCalledWith('t-1', { scheduled: TODAY }, true, 'This Evening');
    expect(onClose).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('swipe-when-tomorrow'));
    expect(onSchedule).toHaveBeenCalledWith('t-1', { scheduled: '2026-11-28' }, false, 'Tomorrow');

    await fireEvent.click(screen.getByTestId('swipe-when-someday'));
    expect(onSchedule).toHaveBeenCalledWith('t-1', 'someday', false, 'Someday');

    const nlInput = screen.getByTestId('swipe-when-nl');
    await fireEvent.input(nlInput, { target: { value: '+3d' } });
    await fireEvent.submit(nlInput.closest('form')!);
    expect(onSchedule).toHaveBeenCalledWith('t-1', { scheduled: '2026-11-30' }, false, expect.any(String));
  });

  it('MobileUpcomingStrip displays 7 day pills with indicator dots and smooth-scrolls to day block', async () => {
    const day2Block = document.createElement('div');
    day2Block.className = 'up-day-block';
    day2Block.dataset.date = '2026-11-29';
    const scrollSpy = vi.fn();
    day2Block.scrollIntoView = scrollSpy;
    document.body.appendChild(day2Block);

    const taskDay2 = makeTask({ id: 't-day2', title: 'Review roadmap' });
    const plans: UserTaskPlan[] = [makePlan('t-day2', { planning: { scheduled: '2026-11-29' } })];
    const onJumpToDate = vi.fn();

    render(MobileUpcomingStrip, {
      props: {
        todayIso: TODAY,
        tasks: [taskDay2],
        plans,
        onJumpToDate,
      },
    });

    expect(screen.getByTestId('mobile-upcoming-strip')).toBeInTheDocument();
    expect(screen.queryByTestId('mob-up-dot-1')).toBeNull();
    expect(screen.getByTestId('mob-up-dot-2')).toBeInTheDocument();
    expect(screen.queryByTestId('mob-up-dot-3')).toBeNull();

    await fireEvent.click(screen.getByTestId('mob-up-pill-2'));
    expect(onJumpToDate).toHaveBeenCalledWith('2026-11-29');
    expect(scrollSpy).toHaveBeenCalledWith({ behavior: 'smooth', block: 'start' });
  });

  it('MobileSelectBanner and MobileBatchDock coordinate multi-select count, Done, and batch actions', async () => {
    const onDone = vi.fn();
    const onClearSelection = vi.fn();
    const onBatchEvening = vi.fn();
    const onBatchComplete = vi.fn();
    const onBatchTrash = vi.fn();
    const onBatchWhen = vi.fn();
    const onBatchMove = vi.fn();

    const { rerender } = render(MobileSelectBanner, {
      props: { selectedCount: 0, onDone, onClearSelection },
    });
    expect(screen.getByTestId('mob-select-count')).toHaveTextContent('Tap tasks to select');

    await rerender({ selectedCount: 2, onDone, onClearSelection });
    expect(screen.getByTestId('mob-select-count')).toHaveTextContent('2 selected');
    await fireEvent.click(screen.getByTestId('mob-select-done'));
    expect(onDone).toHaveBeenCalledTimes(1);

    const dockRender = render(MobileBatchDock, {
      props: {
        selectedCount: 0,
        todayIso: TODAY,
        areas: [],
        projects: [],
        headings: [],
        onBatchWhen,
        onBatchEvening,
        onBatchMove,
        onBatchComplete,
        onBatchTrash,
      },
    });
    expect(screen.getByTestId('batch-btn-evening')).toBeDisabled();

    await dockRender.rerender({
      selectedCount: 2,
      todayIso: TODAY,
      areas: [],
      projects: [],
      headings: [],
      onBatchWhen,
      onBatchEvening,
      onBatchMove,
      onBatchComplete,
      onBatchTrash,
    });
    expect(screen.getByTestId('batch-btn-evening')).not.toBeDisabled();
    await fireEvent.click(screen.getByTestId('batch-btn-evening'));
    expect(onBatchEvening).toHaveBeenCalledTimes(1);
    await fireEvent.click(screen.getByTestId('batch-btn-complete'));
    expect(onBatchComplete).toHaveBeenCalledTimes(1);
    await fireEvent.click(screen.getByTestId('batch-btn-trash'));
    expect(onBatchTrash).toHaveBeenCalledTimes(1);
  });

  it('MobileSearchSheet renders scope chips without desktop kbd badges and filters results', async () => {
    const onNavigate = vi.fn();
    const onSelectTask = vi.fn();
    const runCmd = vi.fn();

    const tasks = [makeTask({ id: 't1', title: 'Buy espresso beans' })];
    const projects: Project[] = [
      {
        id: 'p1',
        title: 'Mobile Polish',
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
      },
    ];
    const areas: Area[] = [];
    const tags: TagEntity[] = [{ id: 'tag1', name: 'urgent', parent_id: null, shortcut_slot: null }];

    render(MobileSearchSheet, {
      props: {
        open: true,
        tasks,
        projects,
        areas,
        tags,
        commands: [{ id: 'theme', label: 'Toggle Theme', icon: 'sun', run: runCmd }],
        onNavigate,
        onSelectTask,
      },
    });

    const sheet = screen.getByTestId('mobile-search-sheet');
    expect(sheet.querySelectorAll('kbd')).toHaveLength(0);

    // Scope chips present
    expect(screen.getByTestId('mob-scope-all')).toBeInTheDocument();
    expect(screen.getByTestId('mob-scope-lists')).toBeInTheDocument();
    expect(screen.getByTestId('mob-scope-todos')).toBeInTheDocument();
    expect(screen.getByTestId('mob-scope-tags')).toBeInTheDocument();
    expect(screen.getByTestId('mob-scope-commands')).toBeInTheDocument();

    // Filter to To-Dos
    await fireEvent.click(screen.getByTestId('mob-scope-todos'));
    const todoRow = screen.getByText('Buy espresso beans');
    await fireEvent.click(todoRow);
    expect(onSelectTask).toHaveBeenCalledWith(tasks[0]);
  });

  it('MobileTaskRow supports 1-tap open, metadata line, zero drag grips, swipes, and 350ms long-press Evening drop', async () => {
    vi.useFakeTimers();

    const task = makeTask({
      id: 't-mob',
      title: 'Polish touch swipe physics',
      notes: 'Include 2-stage reveal',
      effort_minutes: 25,
      deadline: '2026-11-28',
      tag_ids: ['tag-ux'],
    });
    const plan = makePlan('t-mob');
    const allTags: TagEntity[] = [
      { id: 'tag-ux', name: 'ux', parent_id: null, shortcut_slot: null },
    ];

    const onOpenEditor = vi.fn();
    const onToggleComplete = vi.fn();
    const onCompleteAndLog = vi.fn();
    const onMoveToEvening = vi.fn();
    const onToggleSwipeWhen = vi.fn();
    const onTouchDrop = vi.fn();

    const { container } = render(MobileTaskRow, {
      props: {
        context: makeContext(task, plan),
        todayIso: TODAY,
        allTags,
        checklistItems: [
          { id: 'c1', task_id: 't-mob', text: 'Step 1', completed: true },
          { id: 'c2', task_id: 't-mob', text: 'Step 2', completed: false },
        ],
        onOpenEditor,
        onToggleComplete,
        onCompleteAndLog,
        onMoveToEvening,
        onToggleSwipeWhen,
        onTouchDrop,
      },
    });

    // Zero desktop drag grips or hover icons
    expect(container.querySelector('.te-drag-grip')).toBeNull();
    const titleLine = container.querySelector('.mob-title-line')!;
    const metaLine = screen.getByTestId('mob-row-meta');
    const notesGlyph = screen.getByTestId('mob-notes-glyph');
    const chkBadge = screen.getByTestId('mob-checklist-peek-btn');
    expect(titleLine).toContainElement(notesGlyph);
    expect(titleLine).toContainElement(chkBadge);
    expect(metaLine).not.toContainElement(notesGlyph);
    expect(metaLine).not.toContainElement(chkBadge);
    expect(chkBadge).toHaveTextContent('1/2');
    expect(metaLine).toContainElement(screen.getByTestId('mob-effort-chip'));
    expect(screen.getByTestId('mob-effort-chip')).toHaveTextContent('25m');
    expect(screen.getByTestId('mob-dl-flag')).toBeInTheDocument();
    expect(metaLine).toContainElement(screen.getByText('#ux'));

    // 1st tap selects/highlights row without opening editor; 2nd tap opens inline editor
    const rowItem = screen.getByTestId('engine-task-row');
    const surface = screen.getByTestId('mobile-edit-task');
    await fireEvent.click(surface);
    expect(onOpenEditor).not.toHaveBeenCalled();
    expect(rowItem).toHaveAttribute('data-focused', 'true');

    await fireEvent.click(surface);
    expect(onOpenEditor).toHaveBeenCalledWith('t-mob');
    expect(rowItem).not.toHaveAttribute('data-focused', 'true');

    // Short swipe right -> reveals SwipeWhenStrip
    const wrap = container.querySelector('.mob-row-wrap')!;
    await fireEvent.pointerDown(wrap, { pointerId: 1, clientX: 50, clientY: 100, pointerType: 'touch' });
    await fireEvent.pointerMove(window, { pointerId: 1, clientX: 120, clientY: 102, pointerType: 'touch' });
    await fireEvent.pointerUp(window, { pointerId: 1, clientX: 120, clientY: 102, pointerType: 'touch' });
    expect(onToggleSwipeWhen).toHaveBeenCalledWith('t-mob');

    // Deep swipe right -> instant Move to This Evening
    await fireEvent.pointerDown(wrap, { pointerId: 2, clientX: 40, clientY: 100, pointerType: 'touch' });
    await fireEvent.pointerMove(window, { pointerId: 2, clientX: 180, clientY: 102, pointerType: 'touch' });
    await fireEvent.pointerUp(window, { pointerId: 2, clientX: 180, clientY: 102, pointerType: 'touch' });
    expect(onMoveToEvening).toHaveBeenCalledWith('t-mob');

    // Short swipe left -> Complete
    await fireEvent.pointerDown(wrap, { pointerId: 3, clientX: 200, clientY: 100, pointerType: 'touch' });
    await fireEvent.pointerMove(window, { pointerId: 3, clientX: 125, clientY: 102, pointerType: 'touch' });
    await fireEvent.pointerUp(window, { pointerId: 3, clientX: 125, clientY: 102, pointerType: 'touch' });
    expect(onToggleComplete).toHaveBeenCalledWith('t-mob');

    // Deep swipe left -> Complete & Log
    await fireEvent.pointerDown(wrap, { pointerId: 4, clientX: 260, clientY: 100, pointerType: 'touch' });
    await fireEvent.pointerMove(window, { pointerId: 4, clientX: 120, clientY: 102, pointerType: 'touch' });
    await fireEvent.pointerUp(window, { pointerId: 4, clientX: 120, clientY: 102, pointerType: 'touch' });
    expect(onCompleteAndLog).toHaveBeenCalledWith('t-mob');

    // 350ms long-press drag & drop onto This Evening
    const eveningEl = document.createElement('section');
    eveningEl.dataset.dropEvening = '1';
    document.body.appendChild(eveningEl);
    Object.defineProperty(document, 'elementFromPoint', {
      configurable: true,
      writable: true,
      value: vi.fn().mockReturnValue(eveningEl),
    });

    await fireEvent.pointerDown(wrap, { pointerId: 5, clientX: 120, clientY: 100, pointerType: 'touch' });
    // Before 350ms long-press activates, touchmove is NOT prevented so native scrolling works
    const beforeDragMove = new Event('touchmove', { bubbles: true, cancelable: true });
    window.dispatchEvent(beforeDragMove);
    expect(beforeDragMove.defaultPrevented).toBe(false);

    vi.advanceTimersByTime(360);
    expect(document.querySelector('.touch-drag-ghost')).not.toBeNull();

    // While actively dragging, non-passive touchmove MUST call preventDefault()
    const duringDragMove = new Event('touchmove', { bubbles: true, cancelable: true });
    window.dispatchEvent(duringDragMove);
    expect(duringDragMove.defaultPrevented).toBe(true);

    await fireEvent.pointerMove(window, { pointerId: 5, clientX: 120, clientY: 300, pointerType: 'touch' });
    await fireEvent.pointerUp(window, { pointerId: 5, clientX: 120, clientY: 300, pointerType: 'touch' });
    expect(onTouchDrop).toHaveBeenCalledWith('t-mob', { kind: 'evening' });
    expect(document.querySelector('.touch-drag-ghost')).toBeNull();

    // After drag ends, touchmove listener is cleaned up and no longer prevents default
    const afterDragMove = new Event('touchmove', { bubbles: true, cancelable: true });
    window.dispatchEvent(afterDragMove);
    expect(afterDragMove.defaultPrevented).toBe(false);
  });

  it('MobileTaskRow omits mob-meta-line when only notes and checklist indicators are present', () => {
    const task = makeTask({
      id: 't-inline-only',
      title: 'A long mobile task title that wraps across multiple lines on phone viewports',
      notes: 'Keep indicator inline at end of title',
    });

    const { container } = render(MobileTaskRow, {
      props: {
        context: makeContext(task),
        todayIso: TODAY,
        checklistItems: [{ id: 'c1', task_id: 't-inline-only', text: 'Step 1', completed: false }],
      },
    });

    const titleLine = container.querySelector('.mob-title-line')!;
    expect(titleLine).toContainElement(screen.getByTestId('mob-notes-glyph'));
    expect(titleLine).toContainElement(screen.getByTestId('mob-checklist-peek-btn'));
    expect(screen.queryByTestId('mob-row-meta')).toBeNull();
  });

  it('MobileTaskRow long-press highlights and drops onto an editable empty project heading', async () => {
    vi.useFakeTimers();
    const task = makeTask({ id: 't-mob' });
    const onTouchDrop = vi.fn();
    const { container } = render(MobileTaskRow, {
      props: { context: makeContext(task), todayIso: TODAY, onTouchDrop },
    });
    const wrap = container.querySelector('.mob-row-wrap')!;
    const group = document.createElement('div');
    group.dataset.headingId = 'h-launch';
    group.setAttribute('data-heading-readonly', '');
    group.innerHTML = `
      <div class="sec-head proj-sec-head"><h2>Launch</h2></div>
      <p class="quiet-hint" data-heading-dropzone>No active tasks under this heading.</p>
    `;
    document.body.appendChild(group);
    const header = group.querySelector('.proj-sec-head')!;
    const hint = group.querySelector('[data-heading-dropzone]')!;
    const hitTest = vi.fn().mockReturnValue(wrap);
    const originalHitTest = Object.getOwnPropertyDescriptor(document, 'elementFromPoint');
    Object.defineProperty(document, 'elementFromPoint', { configurable: true, value: hitTest });
    const pointer = { pointerId: 1, pointerType: 'touch', clientX: 120 };

    async function move(target: Element, clientY: number) {
      hitTest.mockReturnValue(target);
      await fireEvent.pointerMove(window, { ...pointer, clientY });
    }

    try {
      await fireEvent.pointerDown(wrap, { ...pointer, clientY: 100 });
      vi.advanceTimersByTime(350);
      expect(screen.getByTestId('touch-drag-ghost')).toBeInTheDocument();

      await move(hint, 280);
      expect(hint).not.toHaveClass('drop-target-active');
      group.removeAttribute('data-heading-readonly');

      await move(header.querySelector('h2')!, 240);
      expect(header).not.toHaveClass('drop-target-active');
      await move(hint, 280);
      expect(header).not.toHaveClass('drop-target-active');
      expect(hint).toHaveClass('drop-target-active');
      expect(screen.queryByTestId('magic-drop-line')).not.toBeInTheDocument();

      await fireEvent.pointerUp(window, { ...pointer, clientY: 280 });
      expect(onTouchDrop).toHaveBeenCalledExactlyOnceWith('t-mob', {
        kind: 'heading',
        headingId: 'h-launch',
      });
      expect(hint).not.toHaveClass('drop-target-active');
      expect(screen.queryByTestId('touch-drag-ghost')).not.toBeInTheDocument();
    } finally {
      if (originalHitTest) Object.defineProperty(document, 'elementFromPoint', originalHitTest);
      else Reflect.deleteProperty(document, 'elementFromPoint');
    }
  });

  it.each([
    { line: 'single line', wrapAt: Infinity, caret: 2, movesToNotes: true },
    { line: 'earlier wrapped line', wrapAt: 10, caret: 2, movesToNotes: false },
    { line: 'last wrapped line', wrapAt: 10, caret: 15, movesToNotes: true },
  ])('handles mobile title ArrowDown on the $line', async ({ wrapAt, caret, movesToNotes }) => {
    renderMobileEditor();
    const title = screen.getByTestId<HTMLTextAreaElement>('inline-task-editor-input');
    const notes = screen.getByRole('textbox', { name: 'Task notes' });
    const range = document.createRange();
    // jsdom does not lay out soft-wrapped text; supply the mirror's visual line positions.
    Object.defineProperty(range, 'getBoundingClientRect', {
      value: () => new DOMRect(0, range.startOffset < wrapAt ? 0 : 22, 0, 22),
    });
    vi.spyOn(document, 'createRange').mockReturnValue(range);

    title.focus();
    title.setSelectionRange(caret, caret);
    const arrowDown = new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true });
    await fireEvent(title, arrowDown);

    expect(arrowDown.defaultPrevented).toBe(movesToNotes);
    expect(movesToNotes ? notes : title).toHaveFocus();
  });

  it('MobileTaskEditor flushes dirty content as partial patch before executing Task Actions sheet mutations', async () => {
    const task = makeTask({ id: 't-ed', title: 'Initial title', notes: 'Initial notes' });
    const callOrder: string[] = [];
    const onSaveContent = vi.fn(async () => {
      callOrder.push('save');
    });
    const onDuplicate = vi.fn(async () => {
      callOrder.push('duplicate');
    });
    const onConvertToProject = vi.fn(async () => {
      callOrder.push('convert');
    });
    const onToggleCancel = vi.fn(async () => {
      callOrder.push('cancel');
    });

    renderMobileEditor({
      task,
      debounceMs: 5000,
      onSaveContent,
      onDuplicate,
      onConvertToProject,
      onToggleCancel,
    });

    // Edit title without blurring (no mid-typing save)
    const input = screen.getByTestId('inline-task-editor-input');
    await fireEvent.input(input, { target: { value: 'Updated before duplicate' } });
    expect(onSaveContent).not.toHaveBeenCalled();

    // Open ••• Task Actions and tap Duplicate To-Do
    await fireEvent.click(screen.getByTestId('mob-task-actions-trigger'));
    await fireEvent.click(screen.getByTestId('mob-act-duplicate'));

    await vi.waitFor(() => {
      expect(onSaveContent).toHaveBeenCalledWith('t-ed', {
        title: 'Updated before duplicate',
      });
      expect(onDuplicate).toHaveBeenCalledWith('t-ed');
    });
    expect(callOrder).toEqual(['save', 'duplicate']);
  });

  it('MobileTaskEditor retains focused notes on Task Actions dismissal and restores trigger focus', async () => {
    const task = makeTask({ id: 't-mob-actions-notes', notes: 'Saved notes' });
    const onSaveContent = vi.fn();
    const onClose = vi.fn();
    renderMobileEditor({ task, onSaveContent, onClose });

    const notes = screen.getByRole('textbox', { name: 'Task notes' });
    const trigger = screen.getByTestId('mob-task-actions-trigger');
    notes.focus();
    await fireEvent.input(notes, { target: { value: 'Draft notes' } });
    // Pointer activation must not move focus before the sheet opens.
    expect(await fireEvent.pointerDown(trigger)).toBe(false);
    expect(await fireEvent.mouseDown(trigger)).toBe(false);
    await fireEvent.click(trigger);
    const firstAction = screen.getByTestId('mob-act-evening');
    expect(firstAction).toHaveFocus();

    await fireEvent.keyDown(firstAction, { key: 'Escape' });
    expect(screen.queryByTestId('mob-task-actions-sheet')).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
    expect(notes).toHaveValue('Draft notes');
    expect(onSaveContent).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    clearFieldDraft(makeDraftKey('task', task.id, 'notes'));
  });

  it('MobileTaskEditor commits on blur/visibilitychange/pagehide, restores drafts, protects focused fields, and resets on entity switch', async () => {
    vi.useFakeTimers();
    const taskId = 't-mob-sync';
    saveFieldDraft(makeDraftKey('task', taskId, 'notes'), 'Recovered mobile notes', 'Saved notes');

    const onSaveContent = vi.fn();
    const { rerender } = renderMobileEditor({
      task: makeTask({ id: taskId, title: 'Mobile title', notes: 'Saved notes' }),
      onSaveContent,
    });

    const titleInput = screen.getByTestId('inline-task-editor-input') as HTMLTextAreaElement;
    const notesInput = screen.getByLabelText('Task notes') as HTMLTextAreaElement;
    expect(notesInput.value).toBe('Recovered mobile notes');

    // No mid-typing saves even after 5s
    await fireEvent.focus(titleInput);
    await fireEvent.input(titleInput, { target: { value: 'Typing mobile' } });
    vi.advanceTimersByTime(5000);
    expect(onSaveContent).not.toHaveBeenCalled();

    // Switching focus to notes flushes partial { title } only
    await fireEvent.focus(notesInput);
    expect(onSaveContent).toHaveBeenCalledWith(taskId, { title: 'Typing mobile' });

    // Visibility hidden flushes recovered dirty notes and clears draft
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    await Promise.resolve();
    expect(onSaveContent).toHaveBeenCalledWith(taskId, { notes: 'Recovered mobile notes' });
    expect(loadFieldDraft(makeDraftKey('task', taskId, 'notes'), 'Saved notes')).toBeNull();
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });

    // Protect focused title from remote overwrite; clean blur adopts remote
    onSaveContent.mockClear();
    await fireEvent.focus(titleInput);
    titleInput.setSelectionRange(4, 4);
    await rerender({
      task: makeTask({ id: taskId, title: 'Remote mobile title', notes: 'Recovered mobile notes' }),
    });
    expect(titleInput.value).toBe('Typing mobile');
    expect(titleInput.selectionStart).toBe(4);

    await fireEvent.blur(titleInput);
    expect(onSaveContent).not.toHaveBeenCalled();
    expect(titleInput.value).toBe('Remote mobile title');

    // Entity switch resets baselines & drafts
    await rerender({
      task: makeTask({ id: 't-mob-next', title: 'Next mobile task', notes: 'Next notes' }),
    });
    expect(titleInput.value).toBe('Next mobile task');
    expect(notesInput.value).toBe('Next notes');

    clearFieldDraft(makeDraftKey('task', taskId, 'title'));
    clearFieldDraft(makeDraftKey('task', taskId, 'notes'));
  });

  it('MobileTaskEditor commits on Escape, discards only uncommitted input on Cancel, awaits in-flight save before actions, and resets on Viewer downgrade', async () => {
    // 1. Escape commits dirty edits and closes
    const onSaveEsc = vi.fn();
    const onCloseEsc = vi.fn();
    const escView = renderMobileEditor({
      task: makeTask({ id: 't-mob-esc', title: 'Original', notes: '' }),
      onSaveContent: onSaveEsc,
      onClose: onCloseEsc,
    });
    const escTitle = screen.getByTestId('inline-task-editor-input') as HTMLTextAreaElement;
    await fireEvent.input(escTitle, { target: { value: 'Committed on Escape' } });
    await fireEvent.keyDown(escTitle, { key: 'Escape' });
    await vi.waitFor(() => {
      expect(onSaveEsc).toHaveBeenCalledWith('t-mob-esc', { title: 'Committed on Escape' });
      expect(onCloseEsc).toHaveBeenCalledTimes(1);
    });
    escView.unmount();

    // 2. Cancel discards ONLY uncommitted local input without overwriting remote updates
    const onSaveCancel = vi.fn();
    const onCloseCancel = vi.fn();
    const cancelView = renderMobileEditor({
      task: makeTask({ id: 't-mob-cancel', title: 'Start', notes: 'Initial notes' }),
      onSaveContent: onSaveCancel,
      onClose: onCloseCancel,
    });
    const cancelTitle = screen.getByTestId('inline-task-editor-input') as HTMLTextAreaElement;
    // Remote update arrives while clean
    await cancelView.rerender({
      task: makeTask({ id: 't-mob-cancel', title: 'Remote Title', notes: 'Remote Notes' }),
    });
    await fireEvent.input(cancelTitle, { target: { value: 'Uncommitted typing' } });
    await fireEvent.click(screen.getByTestId('inline-task-editor-cancel'));
    expect(onSaveCancel).not.toHaveBeenCalled();
    expect(onCloseCancel).toHaveBeenCalledTimes(1);
    expect(loadFieldDraft(makeDraftKey('task', 't-mob-cancel', 'title'), 'Remote Title')).toBeNull();
    cancelView.unmount();

    // 3. In-flight blur save is awaited before Duplicate, and Viewer downgrade resets dirty draft
    const callOrder: string[] = [];
    let releaseSave!: () => void;
    const slowSave = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          releaseSave = () => {
            callOrder.push('save-done');
            resolve(true);
          };
        }),
    );
    const onDuplicate = vi.fn(() => {
      callOrder.push('duplicate');
    });
    const view = renderMobileEditor({
      task: makeTask({ id: 't-mob-flight', title: 'Old', notes: '' }),
      onSaveContent: slowSave,
      onDuplicate,
    });
    const titleInput = screen.getByTestId('inline-task-editor-input') as HTMLTextAreaElement;
    await fireEvent.focus(titleInput);
    await fireEvent.input(titleInput, { target: { value: 'New' } });
    const blurP = fireEvent.blur(titleInput);

    await fireEvent.click(screen.getByTestId('mob-task-actions-trigger'));
    await fireEvent.click(screen.getByTestId('mob-act-duplicate'));
    expect(onDuplicate).not.toHaveBeenCalled();

    releaseSave();
    await blurP;
    await vi.waitFor(() => expect(onDuplicate).toHaveBeenCalledWith('t-mob-flight'));
    expect(callOrder).toEqual(['save-done', 'duplicate']);

    // Viewer downgrade resets dirty text to persisted value
    await fireEvent.focus(titleInput);
    await fireEvent.input(titleInput, { target: { value: 'Dirty before viewer' } });
    await view.rerender({
      task: makeTask({ id: 't-mob-flight', title: 'Persisted Title', notes: '' }),
      readOnly: true,
    });
    expect(titleInput.value).toBe('Persisted Title');
    clearFieldDraft(makeDraftKey('task', 't-mob-flight', 'title'));
    view.unmount();

    // 4. Real pointerdown -> blur -> click on Cancel never triggers a blur-commit
    const onSaveSeq = vi.fn();
    const onCloseSeq = vi.fn();
    const seqView = renderMobileEditor({
      task: makeTask({ id: 't-mob-cancel-seq', title: 'Original', notes: '' }),
      onSaveContent: onSaveSeq,
      onClose: onCloseSeq,
    });
    const seqTitle = screen.getByTestId('inline-task-editor-input') as HTMLTextAreaElement;
    const cancelBtn = screen.getByTestId('inline-task-editor-cancel');
    await fireEvent.focus(seqTitle);
    await fireEvent.input(seqTitle, { target: { value: 'Do not commit on cancel' } });
    await fireEvent.pointerDown(cancelBtn);
    await fireEvent.blur(seqTitle);
    await fireEvent.click(cancelBtn);
    expect(onSaveSeq).not.toHaveBeenCalled();
    expect(onCloseSeq).toHaveBeenCalledTimes(1);
    expect(loadFieldDraft(makeDraftKey('task', 't-mob-cancel-seq', 'title'), 'Original')).toBeNull();
    seqView.unmount();

    // 5. Failed Convert flush aborts the action without retrying until the user acts again
    const failMobSave = vi.fn(async () => true).mockResolvedValueOnce(false);
    const onMobConvert = vi.fn();
    const onMobClose = vi.fn();
    renderMobileEditor({
      task: makeTask({ id: 't-mob-abort', title: 'Start', notes: '' }),
      onSaveContent: failMobSave,
      onConvertToProject: onMobConvert,
      onClose: onMobClose,
    });
    const abortInput = screen.getByTestId('inline-task-editor-input');
    const abortTrigger = screen.getByTestId('mob-task-actions-trigger');
    expect(abortInput).toHaveFocus();
    await fireEvent.input(abortInput, { target: { value: 'Fails to save' } });
    await fireEvent.click(abortTrigger);
    expect(failMobSave).not.toHaveBeenCalled();
    await fireEvent.click(screen.getByTestId('mob-act-convert'));
    await vi.waitFor(() => expect(failMobSave).toHaveBeenCalledTimes(1));
    expect(onMobConvert).not.toHaveBeenCalled();
    expect(onMobClose).not.toHaveBeenCalled();
    expect(abortInput).toHaveValue('Fails to save');

    await fireEvent.click(abortTrigger);
    await fireEvent.click(screen.getByTestId('mob-act-convert'));
    await vi.waitFor(() => expect(onMobConvert).toHaveBeenCalledWith('t-mob-abort'));
    expect(failMobSave).toHaveBeenCalledTimes(2);
    expect(onMobClose).toHaveBeenCalledTimes(1);
    expect(loadFieldDraft(makeDraftKey('task', 't-mob-abort', 'title'), 'Start')).toBeNull();
  });

  it('MobileTaskEditor keeps editor open when Done save fails, clears newer draft on Cancel while older save is pending, and isolates per-task failures', async () => {
    // 1. Done stays open when flushSave fails
    const failDoneSave = vi.fn(async () => false);
    const onCloseDone = vi.fn();
    const doneView = renderMobileEditor({
      task: makeTask({ id: 't-mob-done-fail', title: 'Start', notes: '' }),
      onSaveContent: failDoneSave,
      onClose: onCloseDone,
    });
    const doneInput = screen.getByTestId('inline-task-editor-input');
    await fireEvent.input(doneInput, { target: { value: 'Will fail on Done' } });
    await fireEvent.click(screen.getByTestId('inline-task-editor-done'));
    await vi.waitFor(() => expect(failDoneSave).toHaveBeenCalledTimes(1));
    expect(onCloseDone).not.toHaveBeenCalled();
    expect(loadFieldDraft(makeDraftKey('task', 't-mob-done-fail', 'title'), 'Start')).toBe(
      'Will fail on Done',
    );
    clearFieldDraft(makeDraftKey('task', 't-mob-done-fail', 'title'));
    doneView.unmount();

    // 2. Cancel clears a newer uncommitted draft even while an older revision save is still pending
    let resolveRev1!: (ok: boolean) => void;
    const revSave = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          resolveRev1 = resolve;
        }),
    );
    const onCloseCancel = vi.fn();
    const cancelView = renderMobileEditor({
      task: makeTask({ id: 't-mob-cancel-rev', title: 'Base', notes: '' }),
      onSaveContent: revSave,
      onClose: onCloseCancel,
    });
    const revInput = screen.getByTestId('inline-task-editor-input');
    await fireEvent.focus(revInput);
    await fireEvent.input(revInput, { target: { value: 'Rev 1 pending' } });
    const blurRev1 = fireEvent.blur(revInput);

    // While Rev 1 is STILL in flight, user types Rev 2 and clicks Cancel
    await fireEvent.focus(revInput);
    await fireEvent.input(revInput, { target: { value: 'Rev 2 canceled' } });
    const cancelBtn = screen.getByTestId('inline-task-editor-cancel');
    await fireEvent.pointerDown(cancelBtn);
    await fireEvent.blur(revInput);
    await fireEvent.click(cancelBtn);

    expect(onCloseCancel).toHaveBeenCalledTimes(1);
    // Newer uncommitted Rev 2 draft MUST be cleared immediately on Cancel
    expect(loadFieldDraft(makeDraftKey('task', 't-mob-cancel-rev', 'title'), 'Base')).toBeNull();
    resolveRev1(true);
    await blurRev1;
    cancelView.unmount();

    // 3. Failed save on Task A does NOT block actions on Task B
    let resolveFailA!: (ok: boolean) => void;
    const perTaskSave = vi.fn((id: string) => {
      if (id === 't-mob-a') {
        return new Promise<boolean>((resolve) => {
          resolveFailA = resolve;
        });
      }
      return Promise.resolve(true);
    });
    const onDuplicate = vi.fn();
    const switchView = renderMobileEditor({
      task: makeTask({ id: 't-mob-a', title: 'Mob A', notes: '' }),
      onSaveContent: perTaskSave,
      onDuplicate,
    });
    const switchInput = screen.getByTestId('inline-task-editor-input');
    await fireEvent.input(switchInput, { target: { value: 'Mob A failing' } });
    await switchView.rerender({
      task: makeTask({ id: 't-mob-b', title: 'Mob B', notes: '' }),
    });
    resolveFailA(false);
    await Promise.resolve();

    await fireEvent.click(screen.getByTestId('mob-task-actions-trigger'));
    await fireEvent.click(screen.getByTestId('mob-act-duplicate'));
    await vi.waitFor(() => expect(onDuplicate).toHaveBeenCalledWith('t-mob-b'));
    clearFieldDraft(makeDraftKey('task', 't-mob-a', 'title'));
  });

  it('MobileTaskEditor supports soft read-only presence, recovered draft lock, Edit anyway override, mid-edit protection, visibility restore, Viewer lock, and entity-scoped presence lifecycle', async () => {
    const began: Array<{ id: string; field?: string }> = [];
    const ended: string[] = [];
    const taskA = makeTask({ id: 't-mob-pres-a', title: 'Mob A', notes: 'Notes A' });
    const taskB = makeTask({ id: 't-mob-pres-b', title: 'Mob B', notes: '' });
    saveFieldDraft(makeDraftKey('task', taskA.id, 'title'), 'Recovered Mob A', 'Mob A');
    const onSaveContent = vi.fn();

    const view = renderMobileEditor({
      task: taskA,
      editingNotice: 'Editing on another device',
      onSaveContent,
      onBeginEditing: (id, field) => began.push({ id, field }),
      onEndEditing: (id) => ended.push(id),
    });

    const titleInput = screen.getByTestId('inline-task-editor-input') as HTMLTextAreaElement;
    const notesInput = screen.getByLabelText('Task notes') as HTMLTextAreaElement;
    expect(screen.getByTestId('mobile-task-editor-presence-banner')).toHaveTextContent(
      'Editing on another device',
    );
    // Recovered draft stays soft-locked until Edit anyway
    expect(titleInput.value).toBe('Recovered Mob A');
    expect(titleInput).toBeDisabled();
    expect(notesInput).toBeDisabled();
    expect(screen.getByTestId('mob-pill-when')).not.toBeDisabled();
    expect(began).toEqual([]);
    expect(onSaveContent).not.toHaveBeenCalled();

    // Unlock via Edit anyway
    await fireEvent.click(screen.getByTestId('presence-edit-anyway'));
    expect(titleInput).not.toBeDisabled();
    expect(notesInput).not.toBeDisabled();
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();

    await fireEvent.focus(titleInput);
    expect(began).toEqual([{ id: 't-mob-pres-a', field: 'title' }]);

    // Switching to taskB without blurring ends presence for outgoing taskA via shared callback
    await view.rerender({
      task: taskB,
      editingNotice: null,
    });
    expect(ended).toEqual(['t-mob-pres-a']);

    // Mid-edit remote presence arrives on taskB -> must NOT yank focus or disable input
    await fireEvent.focus(titleInput);
    await fireEvent.input(titleInput, { target: { value: 'Editing B' } });
    await view.rerender({
      task: taskB,
      editingNotice: 'Alice is editing',
    });
    expect(titleInput).not.toBeDisabled();
    expect(titleInput.value).toBe('Editing B');
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();

    // Hide keeps open-card lease across tab/app switch; returning visible refreshes lease;
    // Done closes and ends editing for taskB
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    expect(ended).toEqual(['t-mob-pres-a']);
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
    document.dispatchEvent(new Event('visibilitychange'));
    expect(began[began.length - 1]).toEqual({ id: 't-mob-pres-b', field: 'title' });

    // Done closes and ends editing for taskB
    await fireEvent.click(screen.getByTestId('inline-task-editor-done'));
    expect(ended).toEqual(['t-mob-pres-a', 't-mob-pres-b']);

    // Hard Viewer readOnly never renders Edit anyway
    await view.rerender({
      task: taskB,
      readOnly: true,
      editingNotice: 'Alice is editing',
    });
    expect(screen.queryByTestId('presence-edit-anyway')).not.toBeInTheDocument();
    clearFieldDraft(makeDraftKey('task', taskA.id, 'title'));
    clearFieldDraft(makeDraftKey('task', taskB.id, 'title'));
  });

  it('MobileTaskRow renders switchable checkbox, subline, and section overdue cues matching desktop, with deadline priority and suppression for closed/logged/trashed tasks', async () => {
    overdueStyle.setStyle('checkbox');
    try {
      // 1. Carried over from yesterday in checkbox mode -> amber checkbox + compact trailing '1d' (no row tint or pill)
      const yestTask = makeTask({ id: 'mob-ov-1', title: 'Call architect' });
      const yestPlan = makePlan('mob-ov-1', { planning: { scheduled: '2026-11-26' } });
      const yestView = render(MobileTaskRow, {
        props: {
          context: { ...makeContext(yestTask, yestPlan), isOverdue: true },
          todayIso: TODAY,
        },
      });
      const yestRow = screen.getByTestId('engine-task-row');
      const yestChk = yestRow.querySelector('button.mob-chk')!;
      expect(yestRow).not.toHaveClass('is-overdue');
      expect(yestRow).toHaveAttribute('data-overdue', 'true');
      expect(yestRow).toHaveAttribute('data-overdue-style', 'checkbox');
      expect(yestChk).toHaveClass('is-overdue-amber');
      expect(yestChk).not.toHaveClass('is-overdue-deadline');
      expect(screen.queryByTestId('mob-overdue-pill')).not.toBeInTheDocument();
      const yestAge = screen.getByTestId('mob-overdue-age');
      expect(yestAge).toHaveTextContent('1d');
      expect(yestAge).toHaveAttribute('title', 'Scheduled for 2026-11-26');
      expect(yestAge).toHaveAttribute('aria-label', 'Carried over from yesterday (2026-11-26)');
      expect(screen.queryByTestId('mob-overdue-subline')).not.toBeInTheDocument();
      expect(screen.queryByTestId('mob-overdue-date')).not.toBeInTheDocument();

      // Switch live to subline mode -> neutral checkbox, no trailing age, standalone subline on line 2
      overdueStyle.setStyle('subline');
      await tick();
      expect(yestChk).not.toHaveClass('is-overdue-amber');
      expect(screen.queryByTestId('mob-overdue-age')).not.toBeInTheDocument();
      expect(screen.queryByTestId('mob-overdue-date')).not.toBeInTheDocument();
      const yestSubline = screen.getByTestId('mob-overdue-subline');
      expect(yestSubline).toHaveTextContent('Yesterday');
      expect(yestSubline).toHaveAttribute('title', 'Scheduled for 2026-11-26');
      expect(yestSubline).toHaveAttribute('aria-label', 'Carried over from yesterday (2026-11-26)');
      expect(yestSubline.querySelector('.mob-overdue-dot')).not.toBeNull();

      // Switch live to section mode -> neutral checkbox + quiet right-aligned muted date
      overdueStyle.setStyle('section');
      await tick();
      expect(yestRow).toHaveAttribute('data-overdue-style', 'section');
      expect(yestChk).not.toHaveClass('is-overdue-amber');
      expect(yestChk).not.toHaveClass('is-overdue-deadline');
      expect(screen.queryByTestId('mob-overdue-age')).not.toBeInTheDocument();
      expect(screen.queryByTestId('mob-overdue-subline')).not.toBeInTheDocument();
      const yestDate = screen.getByTestId('mob-overdue-date');
      expect(yestDate).toHaveTextContent('Yesterday');
      expect(yestDate).toHaveAttribute('title', 'Scheduled for 2026-11-26');
      expect(yestDate).toHaveAttribute('aria-label', 'Carried over from yesterday (2026-11-26)');
      yestView.unmount();

      // 2. Both past start date (3d) and past deadline (1d):
      // checkbox mode -> red checkbox (deadline priority) + trailing '3d' beside distinct '1d overdue' deadline flag
      // subline mode -> neutral checkbox + '3d ago' in meta line + '1d overdue' flag on right
      // section mode -> red checkbox (deadline priority) + muted short date + '1d overdue' flag on right
      overdueStyle.setStyle('checkbox');
      const bothTask = makeTask({
        id: 'mob-ov-2',
        title: 'Renew passport',
        deadline: '2026-11-26',
      });
      const bothPlan = makePlan('mob-ov-2', { planning: { scheduled: '2026-11-24' } });
      const bothView = render(MobileTaskRow, {
        props: {
          context: { ...makeContext(bothTask, bothPlan), isOverdue: true },
          todayIso: TODAY,
        },
      });
      const bothChk = screen.getByTestId('engine-task-row').querySelector('button.mob-chk')!;
      expect(bothChk).toHaveClass('is-overdue-deadline');
      expect(bothChk).not.toHaveClass('is-overdue-amber');
      expect(screen.getByTestId('mob-overdue-age')).toHaveTextContent('3d');
      const dlFlag = screen.getByTestId('mob-dl-flag');
      expect(dlFlag).toHaveClass('urgent');
      expect(dlFlag).toHaveTextContent('1d overdue');

      overdueStyle.setStyle('subline');
      await tick();
      expect(bothChk).not.toHaveClass('is-overdue-deadline');
      expect(screen.queryByTestId('mob-overdue-age')).not.toBeInTheDocument();
      expect(screen.getByTestId('mob-overdue-subline')).toHaveTextContent('3d ago');
      expect(screen.getByTestId('mob-dl-flag')).toHaveClass('urgent');

      overdueStyle.setStyle('section');
      await tick();
      expect(bothChk).toHaveClass('is-overdue-deadline');
      expect(bothChk).not.toHaveClass('is-overdue-amber');
      expect(screen.queryByTestId('mob-overdue-age')).not.toBeInTheDocument();
      expect(screen.queryByTestId('mob-overdue-subline')).not.toBeInTheDocument();
      const bothDate = screen.getByTestId('mob-overdue-date');
      expect(bothDate).toHaveAttribute('title', 'Scheduled for 2026-11-24');
      expect(bothDate.textContent?.trim()).toMatch(/24/);
      expect(screen.getByTestId('mob-dl-flag')).toHaveClass('urgent');
      bothView.unmount();

      // 3. Scheduled today -> neutral checkbox, no age, subline, or section date
      overdueStyle.setStyle('checkbox');
      const todayTask = makeTask({ id: 'mob-ov-3', title: 'Plan sprint' });
      const todayPlan = makePlan('mob-ov-3', { planning: { scheduled: TODAY } });
      const todayView = render(MobileTaskRow, {
        props: {
          context: makeContext(todayTask, todayPlan),
          todayIso: TODAY,
        },
      });
      const todayRow = screen.getByTestId('engine-task-row');
      expect(todayRow).not.toHaveClass('is-overdue');
      expect(todayRow.querySelector('button.mob-chk')).not.toHaveAttribute('data-overdue-tone');
      expect(screen.queryByTestId('mob-overdue-age')).not.toBeInTheDocument();
      expect(screen.queryByTestId('mob-overdue-subline')).not.toBeInTheDocument();
      expect(screen.queryByTestId('mob-overdue-date')).not.toBeInTheDocument();
      todayView.unmount();

      // 4. Completed, canceled, logged, and trashed tasks NEVER show overdue cues in any mode
      for (const mode of ['checkbox', 'subline', 'section'] as const) {
        overdueStyle.setStyle(mode);
        for (const suppressed of [
          makeTask({ id: 'mob-sup-1', deadline: '2026-11-24', lifecycle: { status: 'completed', at: 5 } }),
          makeTask({ id: 'mob-sup-2', deadline: '2026-11-24', lifecycle: { status: 'canceled', at: 5 } }),
          makeTask({ id: 'mob-sup-3', deadline: '2026-11-24', logged_at: 5 }),
          makeTask({ id: 'mob-sup-4', deadline: '2026-11-24', trashed_at: 5 }),
        ]) {
          const plan = makePlan(suppressed.id, { planning: { scheduled: '2026-11-20' } });
          const view = render(MobileTaskRow, {
            props: {
              context: { ...makeContext(suppressed, plan), isOverdue: true },
              todayIso: TODAY,
            },
          });
          const rowEl = screen.getByTestId('engine-task-row');
          const chk = rowEl.querySelector('button.mob-chk');
          expect(rowEl).not.toHaveClass('is-overdue');
          expect(rowEl).not.toHaveAttribute('data-overdue');
          if (chk) {
            expect(chk).not.toHaveClass('is-overdue-amber');
            expect(chk).not.toHaveClass('is-overdue-deadline');
          }
          expect(screen.queryByTestId('mob-overdue-age')).not.toBeInTheDocument();
          expect(screen.queryByTestId('mob-overdue-subline')).not.toBeInTheDocument();
          expect(screen.queryByTestId('mob-overdue-date')).not.toBeInTheDocument();
          expect(screen.queryByTestId('mob-dl-flag')).not.toBeInTheDocument();
          view.unmount();
        }
      }
    } finally {
      overdueStyle.setStyle('checkbox');
    }
  });
});
