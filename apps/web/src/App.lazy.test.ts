import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import App from './App.svelte';
import { authStore } from './features/auth/authStore.svelte';
import { selectionStore } from './features/batch-dock';
import { LOG_MODE_STORAGE_KEY, mobileShell } from './features/mobile-shell/mobileShellStore.svelte';
import { offsetIsoDate } from './features/views/model';
import { viewRouter } from './features/views/router.svelte';
import { createEmptySnapshot, localTodayIso, type EngineClient, type PlanningBucket, type Snapshot, type Task, type ViewSnapshot } from './lib/engine/client';
import { overdueStyle } from './lib/ui/overdueStyle.svelte';
import { viewport } from './lib/ui/viewport.svelte';

const faults = vi.hoisted(() => ({ sharing: false, invite: false, editor: false, importWizard: false }));
vi.mock(import('./features/sharing/ShareSheet.svelte'), async (importOriginal) => {
  const { default: ShareSheet } = await importOriginal();
  return {
    default: (...args: Parameters<typeof ShareSheet>) => {
      if (faults.sharing) throw new Error('share render failed');
      return ShareSheet(...args);
    },
  };
});

vi.mock(import('./features/sharing/InviteAcceptView.svelte'), async (importOriginal) => {
  const { default: InviteAcceptView } = await importOriginal();
  return {
    default: (...args: Parameters<typeof InviteAcceptView>) => {
      if (faults.invite) throw new Error('invite render failed');
      return InviteAcceptView(...args);
    },
  };
});

vi.mock(import('./features/task-editor/TaskEditorCard.svelte'), async (importOriginal) => {
  const { default: TaskEditorCard } = await importOriginal();
  return {
    default: (...args: Parameters<typeof TaskEditorCard>) => {
      if (faults.editor) throw new Error('editor render failed');
      return TaskEditorCard(...args);
    },
  };
});

vi.mock(import('./features/mobile-interactions/MobileTaskEditor.svelte'), async (importOriginal) => {
  const { default: MobileTaskEditor } = await importOriginal();
  return {
    default: (...args: Parameters<typeof MobileTaskEditor>) => {
      if (faults.editor) throw new Error('editor render failed');
      return MobileTaskEditor(...args);
    },
  };
});

vi.mock(import('./features/import-export/ImportWizard.svelte'), async (importOriginal) => {
  const { default: ImportWizard } = await importOriginal();
  return {
    default: (...args: Parameters<typeof ImportWizard>) => {
      if (faults.importWizard) throw new Error('import render failed');
      return ImportWizard(...args);
    },
  };
});

function snapshotWithTitle(title: string) {
  const task: Task = {
    id: 'todo-1', title, notes: '', processing: 'inbox', parent: null,
    deadline: null, effort_minutes: null, lifecycle: { status: 'open' }, logged_at: null,
    trashed_at: null, assignee_id: null, created_by: 'local-user', updated_by: 'local-user',
    completed_by: null, repeat_occurrence: null, source_url: null, tag_ids: [],
    created_at: 1, updated_at: 1,
  };
  return {
    ...createEmptySnapshot(),
    tasks: [task],
    projects: [{
      id: 'p1', title: 'Weekend', notes: '', area_id: null, planning: 'active' as const,
      deadline: null, evening_intent: false, lifecycle: { status: 'open' as const },
      logged_at: null, trashed_at: null, tag_ids: [], created_by: 'local-user',
      updated_by: 'local-user', created_at: 1, updated_at: 1,
    }],
  };
}

const counts = { inbox: 1, today: 0, upcoming: 0, anytime: 0, someday: 0, logbook: 0, trash: 0 };
const view: ViewSnapshot = {
  view: 'all', tasks: [], user_task_plans: [], projects: [], areas: [], counts,
};

function fakeBoot(snapshot: Snapshot = snapshotWithTitle('Initial todo')) {
  let notify: Parameters<EngineClient['subscribe']>[0] | undefined;
  const exportJson = vi.fn<EngineClient['exportJson']>().mockResolvedValue(JSON.stringify(snapshot));
  const queryView = vi.fn<EngineClient['queryView']>().mockResolvedValue(view);
  const dispatch = vi.fn<EngineClient['dispatch']>();
  const client: EngineClient = {
    init: async () => {},
    subscribe: (listener) => {
      notify = listener;
      return () => { notify = undefined; };
    },
    queryView,
    exportJson,
    dispatch,
    importJson: vi.fn(),
    parseQuickEntry: vi.fn(),
    getUserId: () => 'local-user',
    close: async () => {},
  };
  return {
    takeBrowserBoot: () => ({ client, bootstrapSync: null, preview: Promise.resolve(null), ready: Promise.resolve() }),
    exportJson,
    queryView,
    dispatch,
    changed: () => notify?.({ type: 'initialized' }),
  };
}

const escape = () => fireEvent.keyDown(document.activeElement ?? document.body, { key: 'Escape' });

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((settle) => { resolve = settle; });
  return { promise, resolve };
}

afterEach(() => {
  cleanup();
  viewport.setForTest(1360);
  window.history.replaceState({}, '', '/');
  viewRouter.reset();
  faults.sharing = false;
  faults.invite = false;
  faults.editor = false;
  faults.importWizard = false;
  vi.restoreAllMocks();
});

describe('workspace keyboard row order', () => {
  const base = snapshotWithTitle('Initial todo');
  const task = (id: string, patch: Partial<Task> = {}): Task => ({
    ...base.tasks[0]!, id, title: id, processing: 'processed', ...patch,
  });
  const plan = (taskId: string, planning: PlanningBucket, evening = false) => ({
    task_id: taskId, user_id: 'local-user', planning, evening_intent: evening, today_order: null, updated_at: 1,
  });
  const projectParent = (headingId: string | null = null) => ({
    project: { project_id: 'p1', heading_id: headingId },
  });
  const row = (id: string) => screen.getAllByTestId('engine-task-row').find((el) => el.dataset.taskId === id)!;
  const selectAll = () => {
    const isMac = /mac|iphone|ipad|ipod/i.test(navigator.platform);
    return fireEvent.keyDown(window, { key: 'a', metaKey: isMac, ctrlKey: !isMac });
  };

  afterEach(() => selectionStore.clear());

  it('keeps Today navigation and Shift-click in filtered, grouped and expanded section order', async () => {
    const previousStyle = overdueStyle.style;
    const collapsedKey = 'opending-today-carried-over-collapsed';
    const previousCollapsed = window.sessionStorage.getItem(collapsedKey);
    window.sessionStorage.removeItem(collapsedKey);
    overdueStyle.setStyle('section');
    try {
      const today = localTodayIso();
      const tag_ids = ['focus'];
      viewRouter.reset({ kind: 'today' });
      render(App, { props: fakeBoot({
        ...base,
        tasks: [
          task('project-day', { parent: projectParent(), tag_ids }), task('no-tag'),
          task('evening', { tag_ids }), task('loose-day', { tag_ids }), task('carried', { tag_ids }),
        ],
        tags: [{ id: 'focus', name: 'focus' }],
        user_task_plans: [
          ...['project-day', 'no-tag', 'loose-day'].map((id) => plan(id, { scheduled: today })),
          plan('evening', { scheduled: today }, true),
          plan('carried', { scheduled: offsetIsoDate(today, -1) }),
        ],
      }) });
      await screen.findByTestId('today-view');
      await fireEvent.click(screen.getByTestId('today-group-toggle'));
      await fireEvent.click(screen.getByTestId('tag-filter-toggle'));
      await fireEvent.click(screen.getByTestId('tag-chip-focus'));
      await selectAll();
      expect(selectionStore.ids).toEqual(['carried', 'loose-day', 'project-day', 'evening']);

      await fireEvent.click(screen.getByTestId('carried-over-toggle'));
      await selectAll();
      expect(selectionStore.ids).toEqual(['loose-day', 'project-day', 'evening']);
      row('loose-day').focus();
      // A matching DOM row outside the view model must not reorder or extend selection.
      const decoy = document.createElement('li');
      decoy.dataset.testid = 'engine-task-row';
      decoy.dataset.taskId = 'decoy';
      decoy.tabIndex = 0;
      row('loose-day').after(decoy);
      await fireEvent.keyDown(row('loose-day'), { key: 'ArrowDown' });
      expect(row('project-day')).toHaveFocus();
      await fireEvent.click(row('loose-day'));
      await fireEvent.click(row('evening'), { shiftKey: true });
      expect(selectionStore.ids).toEqual(['loose-day', 'project-day', 'evening']);

      await fireEvent.dblClick(row('project-day'));
      expect(await screen.findByRole('textbox', { name: /task title/i })).toHaveValue('project-day');
      row('loose-day').focus();
      await fireEvent.click(row('evening'), { shiftKey: true });
      // Range uses the rows present at click time, before dismissing the inline editor.
      expect(selectionStore.ids).toEqual(['loose-day', 'evening']);
    } finally {
      overdueStyle.setStyle(previousStyle);
      if (previousCollapsed === null) window.sessionStorage.removeItem(collapsedKey);
      else window.sessionStorage.setItem(collapsedKey, previousCollapsed);
    }
  });

  it('skips Upcoming calendar items, linked deadlines and repeat forecasts between dated task rows', async () => {
    const today = localTodayIso();
    viewRouter.reset({ kind: 'upcoming' });
    render(App, { props: {
      ...fakeBoot({
        ...base,
        tasks: [task('far'), task('due-only', { deadline: offsetIsoDate(today, 2) }), task('soon')],
        user_task_plans: [plan('far', { scheduled: offsetIsoDate(today, 9) }), plan('soon', { scheduled: offsetIsoDate(today, 1) })],
        repeat_templates: [{ id: 'forecast', title: 'Forecast', cadence: { daily: { interval: 3 } } }],
      }),
      calendarEvents: [{ id: 'event', dayOffset: 2, time: '10:00', title: 'Calendar event' }],
    } });
    expect(await screen.findByTestId('upcoming-deadline-due-only')).toBeVisible();
    expect(screen.getByTestId('upcoming-forecast-forecast')).toBeVisible();
    expect(screen.getByText('Calendar event')).toBeVisible();
    row('soon').focus();
    await fireEvent.keyDown(row('soon'), { key: 'ArrowDown' });
    expect(row('far')).toHaveFocus();
    await selectAll();
    expect(selectionStore.ids).toEqual(['soon', 'far']);
  });

  it('tracks a lazy Project view’s heading order and disclosures, then releases it on navigation', async () => {
    viewRouter.reset({ kind: 'project', id: 'p1' });
    render(App, { props: fakeBoot({
      ...base,
      tasks: [
        task('in-second', { parent: projectParent('second') }),
        task('later', { parent: projectParent() }), task('loose', { parent: projectParent() }),
        task('in-first', { parent: projectParent('first') }),
        task('archived', { parent: projectParent('archive') }),
        task('logged', { parent: projectParent(), lifecycle: { status: 'completed', at: 1 }, logged_at: 1 }),
      ],
      headings: ['second', 'first', 'archive'].map((id) => ({
        id, title: id, project_id: 'p1', archived_at: id === 'archive' ? 1 : null,
      })),
      order_entries: ['first', 'second'].map((id, i) => ({
        context: { project: 'p1' }, item_id: id, position: i === 0 ? 'a' : 'b', updated_at: 1,
      })),
      user_task_plans: [plan('later', 'someday')],
    }) });
    await screen.findByText('in-first');
    await selectAll();
    expect(selectionStore.ids).toEqual(['loose', 'in-first', 'in-second']);
    await fireEvent.click(screen.getByTestId('toggle-later'));
    await fireEvent.click(screen.getByTestId('toggle-logged'));
    await fireEvent.click(screen.getByTestId('toggle-archived-headings'));
    expect(screen.getByText('archived')).toBeVisible();
    row('later').focus();
    await fireEvent.keyDown(row('later'), { key: 'ArrowDown' });
    expect(row('logged')).toHaveFocus();
    await fireEvent.keyDown(row('logged'), { key: 'ArrowDown' });
    expect(row('logged')).toHaveFocus();
    await selectAll();
    // Existing selection pruning excludes logged tasks outside Logbook.
    expect(selectionStore.ids).toEqual(['loose', 'in-first', 'in-second', 'later']);

    viewRouter.navigate({ kind: 'all-projects' });
    await screen.findByTestId('special-view-all-projects');
    selectionStore.clear();
    await selectAll();
    expect(selectionStore.ids).toEqual([]);
  });
});

describe('workspace command wiring', () => {
  function useImmediateLogMode(): () => void {
    const storage = window.localStorage;
    const previous = storage.getItem?.(LOG_MODE_STORAGE_KEY);
    storage.setItem?.(LOG_MODE_STORAGE_KEY, 'immediate');
    return () => {
      if (previous == null) storage.removeItem?.(LOG_MODE_STORAGE_KEY);
      else storage.setItem?.(LOG_MODE_STORAGE_KEY, previous);
    };
  }

  it.each(['web dock', 'native shortcut'])('shares batch Done and Undo between %s and the keyboard', async (trigger) => {
    const restoreLogMode = useImmediateLogMode();
    if (trigger === 'native shortcut') vi.stubGlobal('__TAURI_INTERNALS__', {});
    try {
      viewRouter.reset({ kind: 'inbox' });
      const snapshot = snapshotWithTitle('Initial todo');
      snapshot.tasks.push({ ...snapshot.tasks[0]!, id: 'todo-2', title: 'Second todo' });
      const { takeBrowserBoot, dispatch } = fakeBoot(snapshot);
      render(App, { props: { takeBrowserBoot } });
      await screen.findByText('Second todo');
      selectionStore.selectAll(['todo-1', 'todo-2']);
      await tick();
      const isMac = /mac|iphone|ipad|ipod/i.test(navigator.platform);
      const mod = { metaKey: isMac, ctrlKey: !isMac };
      if (trigger === 'native shortcut') await fireEvent.keyDown(window, { key: 'k', ...mod });
      else await fireEvent.click(screen.getByTestId('dock-done'));
      const undo = screen.getByTestId('dock-undo');
      await waitFor(() => expect(undo).toBeEnabled());
      expect(dispatch.mock.calls.map(([action]) => action)).toEqual([
        { type: 'complete_task', task_id: 'todo-1', completed_by: 'local-user' },
        { type: 'complete_task', task_id: 'todo-2', completed_by: 'local-user' },
        { type: 'log_completed', task_ids: ['todo-1', 'todo-2'], project_ids: [] },
      ]);
      expect(selectionStore.ids).toEqual([]);

      await fireEvent.keyDown(window, { key: 'z', ...mod });
      await waitFor(() => expect(undo).toBeDisabled());
      expect(dispatch.mock.calls.slice(3).map(([action]) => action)).toEqual([
        { type: 'reopen_task', task_id: 'todo-2' },
        { type: 'reopen_task', task_id: 'todo-1' },
      ]);
    } finally {
      cleanup();
      selectionStore.clear();
      vi.unstubAllGlobals();
      restoreLogMode();
    }
  });

  it('clears both the phone editor and task selection when completion immediately logs the task', async () => {
    const restoreLogMode = useImmediateLogMode();
    try {
      viewport.setForTest(390);
      viewRouter.reset({ kind: 'inbox' });
      const { takeBrowserBoot, dispatch } = fakeBoot();
      render(App, { props: { takeBrowserBoot } });
      await fireEvent.keyDown(await screen.findByTestId('mobile-edit-task'), { key: 'Enter' });
      const editor = await screen.findByTestId('inline-task-editor');
      expect(mobileShell.isEditingTask).toBe(true);
      selectionStore.selectOnly('todo-1');
      await fireEvent.click(within(editor).getByRole('button', { name: 'Toggle "Initial todo"' }));
      await waitFor(() => expect(editor).not.toBeInTheDocument());
      expect(mobileShell.isEditingTask).toBe(false);
      expect(selectionStore.ids).toEqual([]);
      expect(dispatch.mock.calls.map(([action]) => action)).toEqual([
        { type: 'complete_task', task_id: 'todo-1', completed_by: 'local-user' },
        { type: 'log_completed', task_ids: ['todo-1'], project_ids: [] },
      ]);
    } finally {
      cleanup();
      selectionStore.clear();
      restoreLogMode();
    }
  });

  it('routes unconfirmed deep-link capture through tags, task, plan and checklist commands in order', async () => {
    viewRouter.reset({ kind: 'inbox' });
    const { takeBrowserBoot, dispatch } = fakeBoot();
    render(App, { props: { takeBrowserBoot } });
    await screen.findByText('Initial todo');
    window.dispatchEvent(new CustomEvent('opending:deeplink', { detail: {
      action: 'add', title: '  Via link  ', list: 'Weekend', when: 'tonight',
      tags: ['#Focus', 'focus'], checklist: ['Step'], requires_confirmation: false,
    } }));
    await waitFor(() => expect(dispatch).toHaveBeenCalledTimes(4));
    const calls = dispatch.mock.calls.map(([action]) => action);
    expect(calls.map(({ type }) => type)).toEqual([
      'upsert_tag', 'create_task', 'assign_personal_plan', 'upsert_checklist_item',
    ]);
    const [tag, task, plan, step] = calls;
    if (tag?.type !== 'upsert_tag' || task?.type !== 'create_task') throw new Error('Missing capture actions');
    expect(task).toMatchObject({
      title: 'Via link', parent: { project: { project_id: 'p1', heading_id: null } }, tag_ids: [tag.tag_id],
    });
    expect(plan).toMatchObject({ task_id: task.task_id, planning: { scheduled: localTodayIso() }, evening_intent: true });
    expect(step).toMatchObject({ task_id: task.task_id, text: 'Step' });
  });
});

describe('lazy workspace surfaces', () => {
  it('renders the hydrated preview before engine readiness without exporting it again', async () => {
    viewRouter.reset({ kind: 'inbox' });
    const { takeBrowserBoot, exportJson } = fakeBoot();
    const ready = deferred<void>();
    render(App, { props: {
      takeBrowserBoot: () => ({
        ...takeBrowserBoot(),
        ready: ready.promise,
        preview: Promise.resolve({ snapshot: snapshotWithTitle('Hydrated todo'), userId: 'local-user' }),
      }),
    } });
    expect(await screen.findByText('Hydrated todo')).toBeVisible();
    expect(screen.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'false');
    ready.resolve();
    await waitFor(() => expect(screen.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true'));
    expect(exportJson).not.toHaveBeenCalled();
  });

  it('reloads a browser preview invalidated by an engine event before mount finished', async () => {
    viewRouter.reset({ kind: 'inbox' });
    const { takeBrowserBoot, exportJson } = fakeBoot();
    const ready = deferred<void>();
    render(App, { props: {
      takeBrowserBoot: () => ({
        ...takeBrowserBoot(),
        ready: ready.promise,
        preview: Promise.resolve({ snapshot: snapshotWithTitle('Old preview'), userId: 'local-user' }),
        takePreviewInvalidation: () => true,
      }),
    } });
    expect(await screen.findByText('Old preview')).toBeVisible();
    ready.resolve();
    expect(await screen.findByText('Initial todo')).toBeVisible();
    expect(screen.queryByText('Old preview')).not.toBeInTheDocument();
    expect(exportJson).toHaveBeenCalledOnce();
  });

  it('closes a pending boot and removes late native listeners after unmount', async () => {
    const ready = deferred<void>();
    const listen = deferred<number>();
    const close = vi.fn(async () => {});
    const invoke = vi.fn((command: string) => command === 'plugin:event|listen'
      ? listen.promise
      : Promise.resolve(undefined));
    const { takeBrowserBoot, queryView } = fakeBoot();
    const boot = takeBrowserBoot();
    vi.stubGlobal('__TAURI_INTERNALS__', { invoke, transformCallback: () => 11 });
    try {
      const { unmount } = render(App, { props: {
        takeBrowserBoot: () => ({ ...boot, client: { ...boot.client, close }, ready: ready.promise }),
      } });
      await waitFor(() => expect(invoke).toHaveBeenCalledWith('plugin:event|listen', expect.anything()));
      unmount();
      expect(close).toHaveBeenCalledTimes(1);

      listen.resolve(42);
      ready.resolve();
      await waitFor(() => expect(close).toHaveBeenCalledTimes(2));
      expect(invoke).toHaveBeenCalledWith('plugin:event|unlisten', {
        event: 'opending:deeplink', eventId: 42,
      });
      expect(invoke.mock.calls.map(([command]) => command)).not.toContain('take_pending_deep_link');
      expect(queryView).not.toHaveBeenCalled();
    } finally {
      cleanup();
      vi.unstubAllGlobals();
    }
  });

  it('loads the invitation and its sign-in screen on a direct link', async () => {
    window.history.replaceState({}, '', '/invite/sample-token');
    render(App, { props: fakeBoot() });
    expect(await screen.findByTestId('invite-accept-view')).toBeVisible();
    expect(screen.getByTestId('invite-token-preview')).toHaveTextContent('sample-token');
    expect(screen.getByTestId('auth-screen')).toBeVisible();
  });

  it('dismisses a failed invitation and returns to the workspace', async () => {
    window.history.replaceState({}, '', '/invite/sample-token');
    vi.spyOn(console, 'error').mockImplementation(() => {});
    faults.invite = true;
    render(App, { props: fakeBoot() });
    const recovery = await screen.findByTestId('render-recovery');
    expect(within(recovery).getByRole('textbox', { name: 'Error detail' })).toHaveValue('invite render failed');
    await fireEvent.click(within(recovery).getByRole('button', { name: 'Close' }));
    expect(await screen.findByTestId('today-view')).toBeVisible();
    expect(window.location.pathname).toBe('/');
  });

  it('serializes subscribed refreshes and publishes only the latest tasks and counts', async () => {
    viewRouter.reset({ kind: 'inbox' });
    const { takeBrowserBoot, exportJson, queryView, changed } = fakeBoot();
    render(App, { props: { takeBrowserBoot } });
    expect(await screen.findByText('Initial todo')).toBeVisible();
    await waitFor(() => expect(screen.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true'));

    const slow = deferred<string>();
    const fast = deferred<ViewSnapshot>();
    exportJson.mockReturnValueOnce(slow.promise).mockResolvedValueOnce(JSON.stringify(snapshotWithTitle('Newest todo')));
    queryView.mockResolvedValueOnce({ ...view, counts: { ...counts, inbox: 9 } }).mockReturnValueOnce(fast.promise);
    changed();
    await waitFor(() => expect(exportJson).toHaveBeenCalledTimes(2));
    changed();
    await tick();
    expect(queryView).toHaveBeenCalledTimes(2);

    slow.resolve(JSON.stringify(snapshotWithTitle('Stale todo')));
    await waitFor(() => expect(queryView).toHaveBeenCalledTimes(3));
    expect(screen.queryByText('Stale todo')).not.toBeInTheDocument();
    expect(screen.getByText('Initial todo')).toBeVisible();
    expect(screen.getByTestId('nav-count-inbox')).toHaveTextContent(/^1$/);

    fast.resolve({ ...view, counts: { ...counts, inbox: 2 } });
    expect(await screen.findByText('Newest todo')).toBeVisible();
    expect(screen.getByTestId('nav-count-inbox')).toHaveTextContent(/^2$/);
  });

  it('refreshes for the effective auth identity and retains it during expiry', async () => {
    viewRouter.reset({ kind: 'inbox' });
    const { takeBrowserBoot, queryView } = fakeBoot();
    const { mode, user, serverUrl } = authStore;
    try {
      render(App, { props: { takeBrowserBoot } });
      await screen.findByText('Initial todo');
      expect(queryView).toHaveBeenLastCalledWith(expect.objectContaining({ user_id: 'local-user' }));

      authStore.serverUrl = '';
      authStore.mode = 'authenticated';
      authStore.user = {
        id: 'remote-user', display_name: 'Remote User', username: 'remote', email: 'remote@example.test',
        role: 'member', scopes: [], actor_type: 'human', forbid_hard_delete: false,
        totp_enabled: false, passkey_count: 0,
      };
      await waitFor(() => expect(queryView).toHaveBeenLastCalledWith(expect.objectContaining({ user_id: 'remote-user' })));
      const authenticatedReads = queryView.mock.calls.length;

      authStore.user = null;
      authStore.mode = 'auth-expired';
      await tick();
      expect(queryView).toHaveBeenCalledTimes(authenticatedReads);

      authStore.mode = 'local-only';
      await waitFor(() => expect(queryView).toHaveBeenLastCalledWith(expect.objectContaining({ user_id: 'local-user' })));
    } finally {
      authStore.mode = mode;
      authStore.user = user;
      authStore.serverUrl = serverUrl;
    }
  });

  it('isolates a broken workspace view and remounts it on demand', async () => {
    viewRouter.reset({ kind: 'inbox' });
    const log = vi.spyOn(console, 'error').mockImplementation(() => {});
    let fail = true;
    const taskRow = createRawSnippet(() => ({ render: () => {
      if (fail) throw new Error('<b>view render failed</b>');
      return '<li>Recovered row</li>';
    } }));
    render(App, { props: { ...fakeBoot(), taskRow } });
    expect(await screen.findByTestId('render-recovery')).toHaveTextContent('Something went wrong rendering this view');
    expect(screen.getByRole('textbox', { name: 'Error detail' })).toHaveValue('<b>view render failed</b>');
    expect(screen.getByTestId('sidebar')).toBeVisible();
    expect(log).toHaveBeenCalled();
    fail = false;
    await fireEvent.click(screen.getByRole('button', { name: 'Reload view' }));
    expect(await screen.findByText('Recovered row')).toBeVisible();
  });

  it('leaves a failed view via Shortcuts, Tags, or a different route without reloading', async () => {
    viewRouter.reset({ kind: 'inbox' });
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const taskRow = createRawSnippet(() => ({ render: () => { throw new Error('inbox render failed'); } }));
    render(App, { props: { ...fakeBoot(), taskRow } });
    expect(await screen.findByTestId('render-recovery')).toBeVisible();

    await fireEvent.keyDown(window, { key: '?' });
    expect(await screen.findByTestId('shortcuts-hub')).toBeVisible();
    await escape();
    expect(await screen.findByTestId('render-recovery')).toBeVisible();

    await fireEvent.click(screen.getByTestId('manage-tags-trigger'));
    expect(await screen.findByTestId('tag-manager-view')).toBeVisible();
    await escape();
    expect(await screen.findByTestId('render-recovery')).toBeVisible();

    await fireEvent.click(screen.getByTestId('nav-today'));
    expect(await screen.findByTestId('today-view')).toBeVisible();
    expect(screen.queryByTestId('render-recovery')).not.toBeInTheDocument();
  });

  it.each([1360, 390])('dismisses a failed editor without remounting the view at width %i', async (width) => {
    viewport.setForTest(width);
    viewRouter.reset({ kind: 'inbox' });
    vi.spyOn(console, 'error').mockImplementation(() => {});
    faults.editor = true;
    render(App, { props: fakeBoot() });
    const inbox = await screen.findByTestId('inbox-view');
    if (width === 390) {
      await fireEvent.keyDown(await screen.findByTestId('mobile-edit-task'), { key: 'Enter' });
    } else {
      await fireEvent.dblClick(await screen.findByTestId('engine-task-row'));
    }
    const recovery = await screen.findByTestId('render-recovery');
    expect(inbox).toContainElement(recovery);
    await fireEvent.click(within(recovery).getByRole('button', { name: 'Close' }));
    expect(await screen.findByText('Initial todo')).toBeVisible();
    expect(screen.getByTestId('inbox-view')).toBe(inbox);
    expect(screen.queryByTestId('render-recovery')).not.toBeInTheDocument();
  });

  it('enables BatchDock Undo after saving an editor change', async () => {
    viewRouter.reset({ kind: 'inbox' });
    const { takeBrowserBoot, dispatch } = fakeBoot();
    render(App, { props: { takeBrowserBoot } });
    const row = await screen.findByTestId('engine-task-row');
    const undo = screen.getByTestId('dock-undo');
    expect(undo).toBeDisabled();

    await fireEvent.dblClick(row);
    const title = await screen.findByRole('textbox', { name: /task title/i });
    await fireEvent.input(title, { target: { value: 'Edited todo' } });
    await fireEvent.blur(title);
    expect(dispatch).toHaveBeenLastCalledWith(expect.objectContaining({
      type: 'update_task_content', task_id: 'todo-1', title: 'Edited todo',
    }));
    await waitFor(() => expect(undo).toBeEnabled());

    await fireEvent.click(undo);
    expect(dispatch).toHaveBeenLastCalledWith(expect.objectContaining({
      type: 'update_task_content', task_id: 'todo-1', title: 'Initial todo',
    }));
    await waitFor(() => expect(undo).toBeDisabled());
  });

  it('retries a failed Preferences section without losing search, category, or backup preview', async () => {
    vi.spyOn(console, 'error').mockImplementation(() => {});
    render(App, { props: fakeBoot() });
    const isMac = /mac|iphone|ipad|ipod/i.test(navigator.platform);
    await fireEvent.keyDown(window, { key: ',', metaKey: isMac, ctrlKey: !isMac });
    const dialog = await screen.findByTestId('preferences-view');
    await fireEvent.click(screen.getByTestId('pref-cat-data'));
    expect(await screen.findByTestId('import-wizard')).toBeVisible();

    const content = JSON.stringify(snapshotWithTitle('Backup task'));
    const file = new File([content], 'backup.json', { type: 'application/json' });
    Object.defineProperty(file, 'text', { value: async () => content });
    await fireEvent.change(screen.getByTestId('pref-import-input'), { target: { files: [file] } });
    expect(await screen.findByTestId('pref-import-preview')).toHaveTextContent('backup.json');

    faults.importWizard = true;
    const search = screen.getByRole('searchbox', { name: 'Search settings' });
    await fireEvent.input(search, { target: { value: 'import' } });
    const retry = await screen.findByRole('button', { name: 'Retry' });
    const backupPreview = screen.getByTestId('pref-import-preview');
    expect(dialog).toContainElement(retry);
    expect(search).toHaveValue('import');
    expect(backupPreview).toBeVisible();

    faults.importWizard = false;
    await fireEvent.click(retry);
    expect(await screen.findByTestId('import-wizard')).toBeVisible();
    expect(screen.getByTestId('preferences-view')).toBe(dialog);
    expect(screen.getByTestId('pref-import-preview')).toBe(backupPreview);
    expect(search).toHaveValue('import');
    await fireEvent.click(screen.getByTestId('preferences-search-clear'));
    expect(screen.getByTestId('pref-cat-data')).toHaveAttribute('aria-selected', 'true');
  });

  it('isolates a broken lazy overlay and retries it without remounting the workspace', async () => {
    viewRouter.reset({ kind: 'project', id: 'p1' });
    vi.spyOn(console, 'error').mockImplementation(() => {});
    faults.sharing = true;
    render(App, { props: fakeBoot() });
    const trigger = await screen.findByTestId('project-share-btn');
    await fireEvent.click(trigger);
    expect(await screen.findByRole('textbox', { name: 'Error detail' })).toHaveValue('share render failed');
    expect(screen.getByTestId('project-share-btn')).toBe(trigger);
    faults.sharing = false;
    await fireEvent.click(screen.getByRole('button', { name: 'Reload view' }));
    expect(await screen.findByTestId('share-sheet')).toBeVisible();
    await escape();
    expect(screen.queryByTestId('share-sheet')).not.toBeInTheDocument();
  });

  it.each([390, 1360])('keeps Welcome behind Quick Entry only on mobile (width %i)', async (width) => {
    const phone = width === 390;
    viewport.setForTest(width);
    const { takeBrowserBoot, exportJson } = fakeBoot();
    exportJson.mockResolvedValue(JSON.stringify(createEmptySnapshot()));
    render(App, { props: { takeBrowserBoot } });
    const welcome = await screen.findByTestId('first-run-welcome-modal');
    expect(welcome).toBeVisible();

    await fireEvent.click(screen.getByTestId(phone ? 'mtab-add' : 'dock-new-task'));
    expect(screen.getByTestId(phone ? 'mobile-quick-entry-sheet' : 'qe-card')).toBeVisible();
    if (phone) {
      expect(welcome).toBeVisible();
    } else {
      expect(welcome).not.toBeInTheDocument();
    }
  });

  it('dismisses the nested mobile theme via its binding and clears workspace modals on navigation', async () => {
    viewport.setForTest(390);
    viewRouter.reset({ kind: 'today' });
    render(App, { props: fakeBoot() });
    await screen.findByTestId('today-view');
    const options = screen.getByRole('button', { name: 'View options' });
    await fireEvent.click(options);
    await fireEvent.click(screen.getByTestId('nested-theme-trigger'));
    expect(screen.getByTestId('nested-theme-surface')).toBeVisible();
    await escape();
    expect(screen.queryByTestId('nested-theme-surface')).not.toBeInTheDocument();
    expect(screen.getByTestId('options-surface')).toBeVisible();

    await fireEvent.click(options);
    expect(screen.queryByTestId('options-surface')).not.toBeInTheDocument();
    await fireEvent.click(screen.getByTestId('mtab-add'));
    expect(screen.getByTestId('mobile-quick-entry-sheet')).toBeVisible();
    await fireEvent.click(screen.getByTestId('mtab-inbox'));
    expect(screen.queryByTestId('mobile-quick-entry-sheet')).not.toBeInTheDocument();
    expect(await screen.findByTestId('inbox-view')).toBeVisible();
  });

  it.each([1360, 390])('opens and dismisses lazy surfaces at width %i', async (width) => {
    const phone = width === 390;
    viewport.setForTest(width);
    viewRouter.reset({ kind: 'project', id: 'p1' });
    render(App, { props: fakeBoot() });
    await fireEvent.click(await screen.findByTestId('project-share-btn'));
    expect(await screen.findByTestId('share-sheet')).toBeVisible();
    await fireEvent.click(screen.getByTestId('share-open-auth-btn'));
    expect(await screen.findByTestId('auth-screen')).toBeVisible();
    await escape();
    expect(screen.queryByTestId('auth-screen')).not.toBeInTheDocument();

    if (phone) {
      await fireEvent.click(screen.getByTestId('mobile-menu'));
      await fireEvent.click(screen.getByTestId('drawer-prefs-btn'));
    } else {
      const isMac = /mac|iphone|ipad|ipod/i.test(navigator.platform);
      await fireEvent.keyDown(window, { key: ',', metaKey: isMac, ctrlKey: !isMac });
    }
    expect(await screen.findByTestId('preferences-view')).toBeVisible();
    await fireEvent.click(screen.getByTestId('pref-cat-data'));
    expect(await screen.findByTestId('import-wizard')).toBeVisible();
    await escape();
    expect(screen.queryByTestId('preferences-view')).not.toBeInTheDocument();

    if (phone) {
      await fireEvent.click(screen.getByTestId('mobile-menu'));
      await fireEvent.click(screen.getByTestId('drawer-shortcuts-btn'));
    } else {
      await fireEvent.keyDown(window, { key: '?' });
    }
    expect(await screen.findByTestId('shortcuts-hub')).toBeVisible();
    await escape();
    expect(screen.queryByTestId('shortcuts-hub')).not.toBeInTheDocument();

    if (phone) {
      await fireEvent.click(screen.getByTestId('mobile-menu'));
      await fireEvent.click(screen.getByTestId('drawer-tags-btn'));
    } else {
      await fireEvent.click(screen.getByTestId('manage-tags-trigger'));
    }
    const tags = phone ? 'manage-tags-surface' : 'tag-manager-view';
    expect(await screen.findByTestId(tags)).toBeVisible();
    await escape();
    expect(screen.queryByTestId(tags)).not.toBeInTheDocument();

    viewRouter.navigate({ kind: 'inbox' });
    if (phone) {
      await fireEvent.keyDown(await screen.findByTestId('mobile-edit-task'), { key: 'Enter' });
    } else {
      await fireEvent.dblClick(await screen.findByTestId('engine-task-row'));
    }
    const title = await screen.findByRole('textbox', { name: /task title/i });
    expect(title).toHaveValue('Initial todo');
    await fireEvent.keyDown(title, { key: 'Escape' });
    expect(await screen.findByTestId('engine-task-row')).toBeVisible();
  });
});
