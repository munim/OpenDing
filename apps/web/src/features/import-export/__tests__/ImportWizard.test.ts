import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { createEmptySnapshot, type EngineClient, type Snapshot } from '../../../lib/engine/client';
import { detectImportFormat, ImportWizard, mergeSnapshots } from '../index';

function makeMockEngine(initial: Snapshot = createEmptySnapshot()): {
  engine: EngineClient;
  importJson: ReturnType<typeof vi.fn>;
  exportJson: ReturnType<typeof vi.fn>;
} {
  let current = initial;
  const exportJson = vi.fn(async () => JSON.stringify(current));
  const importJson = vi.fn(async (payload: string) => {
    current = JSON.parse(payload) as Snapshot;
    return {
      tasks: current.tasks.length,
      user_task_plans: current.user_task_plans.length,
      projects: current.projects.length,
      areas: current.areas.length,
      headings: current.headings.length,
      checklist_items: current.checklist_items.length,
      tags: current.tags.length,
      reminders: current.reminders.length,
      repeat_templates: current.repeat_templates.length,
      order_entries: current.order_entries.length,
      external_refs: current.external_refs.length,
      share_grants: current.share_grants.length,
    };
  });

  const engine: EngineClient = {
    init: vi.fn(async () => undefined),
    dispatch: vi.fn(),
    queryView: vi.fn(),
    subscribe: vi.fn(() => () => undefined),
    exportJson,
    importJson,
    parseQuickEntry: vi.fn(),
    getUserId: () => '01936c8a-0000-7000-8000-000000000001',
    close: vi.fn(async () => undefined),
  };

  return { engine, importJson, exportJson };
}

function makeFile(name: string, content: string, type = 'text/plain'): File {
  const file = new File([content], name, { type });
  if (typeof file.text !== 'function') {
    Object.defineProperty(file, 'text', {
      value: async () => content,
    });
  }
  return file;
}

describe('detectImportFormat', () => {
  it('auto-detects opending-backup-v1, things3, todoist json/csv, and markdown', () => {
    expect(
      detectImportFormat(
        'backup.json',
        JSON.stringify({ format: 'opending-backup-v1', schema_version: 1 }),
      ),
    ).toBe('opending_json');
    expect(detectImportFormat('things.json', JSON.stringify({ tm_tasks: [] }))).toBe(
      'things3_json',
    );
    expect(detectImportFormat('todoist.json', JSON.stringify({ projects: [], items: [] }))).toBe(
      'todoist_json',
    );
    expect(detectImportFormat('tasks.csv', 'TYPE,CONTENT\ntask,Hello')).toBe('todoist_csv');
    expect(detectImportFormat('notes.md', '# Work\n- [ ] Task')).toBe('markdown');
  });
});

describe('ImportWizard', () => {
  it('supports drag-and-drop Markdown preview, displays warnings safely, and commits atomically locally', async () => {
    const { engine, importJson } = makeMockEngine();
    const onImported = vi.fn();

    render(ImportWizard, {
      props: {
        engineClient: engine,
        todayIso: '2026-11-27',
        isAuthenticated: false,
        onImported,
      },
    });

    const md = [
      '### Orphan <script>alert(1)</script> Heading',
      '- [ ] Ship wizard #web due:2026-12-01',
      '  - [x] Drag and drop',
      '  - [ ] Confirm button',
    ].join('\n');

    const file = makeFile('tasks.md', md, 'text/markdown');
    const dropzone = screen.getByTestId('import-dropzone');

    await fireEvent.dragOver(dropzone);
    await fireEvent.drop(dropzone, {
      dataTransfer: { files: [file] },
    });

    await waitFor(() => {
      expect(screen.getByTestId('import-wizard-preview')).toBeTruthy();
    });

    expect(screen.getByTestId('import-count-projects').textContent).toBe('1');
    expect(screen.getByTestId('import-count-headings').textContent).toBe('1');
    expect(screen.getByTestId('import-count-tasks').textContent).toBe('1');
    expect(screen.getByTestId('import-count-checklists').textContent).toBe('2');
    expect(screen.getByTestId('import-count-tags').textContent).toBe('1');

    // Warning renders as escaped text, never executable script tag.
    const warningsBox = screen.getByTestId('import-wizard-warnings');
    expect(warningsBox.textContent).toContain('<script>alert(1)</script>');
    expect(warningsBox.querySelector('script')).toBeNull();

    // Preview must NOT have mutated storage yet.
    expect(importJson).not.toHaveBeenCalled();

    await fireEvent.click(screen.getByTestId('import-wizard-commit'));

    await waitFor(() => {
      expect(onImported).toHaveBeenCalledTimes(1);
    });
    expect(importJson).toHaveBeenCalledTimes(1);
    const committed = JSON.parse(importJson.mock.calls[0]![0] as string) as Snapshot;
    expect(committed.tasks).toHaveLength(1);
    expect(committed.tasks[0]!.title).toBe('Ship wizard');
    expect(committed.checklist_items).toHaveLength(2);
  });

  it('calls server /api/v1/import/preview and /api/v1/import/commit when authenticated', async () => {
    const onImported = vi.fn();
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/import/preview')) {
        return new Response(
          JSON.stringify({
            format: 'todoist_csv',
            mode: 'merge',
            areas: 0,
            projects: 1,
            headings: 1,
            tasks: 2,
            checklist_items: 1,
            tags: 2,
            skipped: 0,
            warnings: ['Row 3: unparsed recurring rule preserved in notes'],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/import/commit')) {
        return new Response(
          JSON.stringify({
            format: 'todoist_csv',
            mode: 'merge',
            areas: 0,
            projects: 1,
            headings: 1,
            tasks: 2,
            checklist_items: 1,
            tags: 2,
            skipped: 0,
            warnings: [],
            applied_ops: 7,
            latest_seq: 42,
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response('{}', { status: 404 });
    });

    render(ImportWizard, {
      props: {
        engineClient: null,
        todayIso: '2026-11-27',
        isAuthenticated: true,
        serverUrl: 'https://sync.example.com',
        fetchImpl: fetchMock,
        onImported,
      },
    });

    expect(screen.getByTestId('import-wizard-target').textContent?.trim()).toBe('Cloud Sync');

    const csv = 'TYPE,CONTENT,DESCRIPTION,PRIORITY,INDENT\ntask,Sync task @home,,1,1\n';
    const file = makeFile('todoist.csv', csv, 'text/csv');
    const dropzone = screen.getByTestId('import-dropzone');
    await fireEvent.drop(dropzone, { dataTransfer: { files: [file] } });

    await waitFor(() => {
      expect(screen.getByTestId('import-wizard-preview')).toBeTruthy();
    });
    expect(screen.getByTestId('import-count-tasks').textContent).toBe('2');
    expect(screen.getByTestId('import-wizard-warnings').textContent).toContain(
      'unparsed recurring rule',
    );
    expect(fetchMock).toHaveBeenCalledTimes(1);

    await fireEvent.click(screen.getByTestId('import-wizard-commit'));

    await waitFor(() => {
      expect(onImported).toHaveBeenCalledTimes(1);
    });
    expect(fetchMock).toHaveBeenCalledTimes(2);
    expect(String(fetchMock.mock.calls[1]![0])).toBe('https://sync.example.com/api/v1/import/commit');
  });

  it('shows actionable error and preserves workspace when payload or server commit fails', async () => {
    const { engine, importJson } = makeMockEngine();
    const onImported = vi.fn();

    render(ImportWizard, {
      props: {
        engineClient: engine,
        todayIso: '2026-11-27',
        isAuthenticated: false,
        onImported,
      },
    });

    const badFile = makeFile('corrupt.json', '{not valid json', 'application/json');
    const dropzone = screen.getByTestId('import-dropzone');
    await fireEvent.drop(dropzone, { dataTransfer: { files: [badFile] } });

    await waitFor(() => {
      expect(screen.getByTestId('import-wizard-error')).toBeTruthy();
    });
    expect(screen.queryByTestId('import-wizard-preview')).toBeNull();
    expect(importJson).not.toHaveBeenCalled();
    expect(onImported).not.toHaveBeenCalled();
  });

  it('handles server commit rejection cleanly without calling onImported', async () => {
    const onImported = vi.fn();
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      if (url.endsWith('/api/v1/import/preview')) {
        return new Response(
          JSON.stringify({
            format: 'markdown',
            mode: 'merge',
            areas: 0,
            projects: 0,
            headings: 0,
            tasks: 1,
            checklist_items: 0,
            tags: 0,
            skipped: 0,
            warnings: [],
          }),
          { status: 200, headers: { 'Content-Type': 'application/json' } },
        );
      }
      return new Response(
        JSON.stringify({ code: 'insufficient_scope', message: "missing required scope 'write_tasks'" }),
        { status: 403, headers: { 'Content-Type': 'application/json' } },
      );
    });

    render(ImportWizard, {
      props: {
        engineClient: null,
        isAuthenticated: true,
        serverUrl: 'https://sync.example.com',
        fetchImpl: fetchMock,
        onImported,
      },
    });

    const file = makeFile('notes.md', '- [ ] Test task', 'text/markdown');
    await fireEvent.drop(screen.getByTestId('import-dropzone'), {
      dataTransfer: { files: [file] },
    });

    await waitFor(() => {
      expect(screen.getByTestId('import-wizard-commit')).toBeTruthy();
    });

    await fireEvent.click(screen.getByTestId('import-wizard-commit'));

    await waitFor(() => {
      expect(screen.getByTestId('import-wizard-error').textContent).toContain('write_tasks');
    });
    expect(onImported).not.toHaveBeenCalled();
  });

  it('rejects files larger than 16 MiB upfront without reading file contents', async () => {
    const { engine, importJson } = makeMockEngine();
    const onImported = vi.fn();

    render(ImportWizard, {
      props: {
        engineClient: engine,
        todayIso: '2026-11-27',
        isAuthenticated: false,
        onImported,
      },
    });

    const oversized = new File(['x'], 'huge-backup.json', { type: 'application/json' });
    const textSpy = vi.fn(async () => 'should not be read');
    Object.defineProperty(oversized, 'size', { value: 16 * 1024 * 1024 + 1 });
    Object.defineProperty(oversized, 'text', { value: textSpy });

    await fireEvent.drop(screen.getByTestId('import-dropzone'), {
      dataTransfer: { files: [oversized] },
    });

    await waitFor(() => {
      expect(screen.getByTestId('import-wizard-error').textContent).toContain('16 MiB');
    });
    expect(textSpy).not.toHaveBeenCalled();
    expect(importJson).not.toHaveBeenCalled();
    expect(onImported).not.toHaveBeenCalled();
  });
});

describe('mergeSnapshots', () => {
  it('remaps colliding reminder, repeat_template, order_entry, external_ref, and checklist IDs & FKs', () => {
    const now = 1_764_201_600_000;
    const uid = '01936c8a-0000-7000-8000-000000000001';
    const base: Snapshot = {
      areas: [
        {
          id: 'area-1',
          name: 'Work',
          tag_ids: ['tag-1'],
          created_by: uid,
          updated_by: uid,
          created_at: now,
          updated_at: now,
        },
      ],
      projects: [
        {
          id: 'proj-1',
          title: 'Launch',
          notes: '',
          area_id: 'area-1',
          planning: 'active',
          deadline: null,
          evening_intent: false,
          lifecycle: { status: 'open' },
          logged_at: null,
          trashed_at: null,
          tag_ids: ['tag-1'],
          created_by: uid,
          updated_by: uid,
          created_at: now,
          updated_at: now,
        },
      ],
      headings: [
        { id: 'head-1', project_id: 'proj-1', title: 'Phase 1', archived_at: null, created_at: now, updated_at: now },
      ],
      tasks: [
        {
          id: 'task-1',
          title: 'Existing task',
          notes: '',
          processing: 'processed',
          parent: { project: { project_id: 'proj-1', heading_id: 'head-1' } },
          deadline: null,
          effort_minutes: null,
          lifecycle: { status: 'open' },
          logged_at: null,
          trashed_at: null,
          assignee_id: null,
          created_by: uid,
          updated_by: uid,
          completed_by: null,
          repeat_occurrence: { template_id: 'tpl-1', occurrence_date: '2026-11-27' },
          source_url: null,
          tag_ids: ['tag-1'],
          created_at: now,
          updated_at: now,
        },
      ],
      checklist_items: [
        { id: 'chk-1', task_id: 'task-1', text: 'Step 1', completed: false, created_at: now, updated_at: now },
      ],
      tags: [
        { id: 'tag-1', name: 'Core', parent_id: null, shortcut_slot: null, created_at: now, updated_at: now },
      ],
      reminders: [
        { id: 'rem-1', task_id: 'task-1', time: '09:00', timezone: 'UTC', state: { status: 'pending' }, updated_at: now },
      ],
      repeat_templates: [
        {
          id: 'tpl-1',
          target_kind: 'task',
          title: 'Weekly',
          notes: '',
          parent: { project: { project_id: 'proj-1', heading_id: 'head-1' } },
          mode: 'fixed_schedule',
          cadence: { unit: 'daily', interval: 1 },
          deadline_offset_days: null,
          reminder_time: null,
          end_date: null,
          paused: false,
          stopped_at: null,
          created_by: uid,
          updated_at: now,
        },
      ],
      user_task_plans: [
        { user_id: uid, task_id: 'task-1', planning: { scheduled: '2026-11-27' }, evening_intent: false, today_order: 'a0', updated_at: now },
      ],
      order_entries: [
        { context: { checklist: 'task-1' }, item_id: 'chk-1', position: 'a0', updated_at: now },
        { context: { project: 'proj-1' }, item_id: 'task-1', position: 'a0', updated_at: now },
      ],
      external_refs: [
        { id: 'ext-1', task_id: 'task-1', provider: 'github', external_id: '1', external_url: 'https://example.com/1', remote_status: null, sync_mode: 'link_only', last_synced_at: null },
      ],
      share_grants: [],
    };

    const merged = mergeSnapshots(base, structuredClone(base));
    expect(merged.tasks).toHaveLength(2);
    expect(merged.reminders).toHaveLength(2);
    expect(merged.repeat_templates).toHaveLength(2);
    expect(merged.external_refs).toHaveLength(2);
    expect(merged.order_entries).toHaveLength(4);

    const newTask = merged.tasks[1]!;
    const newProject = merged.projects[1]!;
    const newHeading = merged.headings[1]!;
    const newChecklist = merged.checklist_items[1]!;
    const newReminder = merged.reminders[1]!;
    const newTemplate = merged.repeat_templates[1]!;
    const newExtRef = merged.external_refs[1]!;
    const newChecklistOrder = merged.order_entries[2]!;
    const newProjectOrder = merged.order_entries[3]!;

    expect(newTask.id).not.toBe('task-1');
    expect(newReminder.id).not.toBe('rem-1');
    expect(newReminder.task_id).toBe(newTask.id);

    expect(newTemplate.id).not.toBe('tpl-1');
    expect(newTask.repeat_occurrence?.template_id).toBe(String(newTemplate.id));
    expect(newTemplate.parent).toEqual({
      project: { project_id: newProject.id, heading_id: String(newHeading.id) },
    });

    expect(newExtRef.id).not.toBe('ext-1');
    expect(newExtRef.task_id).toBe(newTask.id);

    expect(newChecklist.id).not.toBe('chk-1');
    expect(newChecklistOrder.context).toEqual({ checklist: newTask.id });
    expect(newChecklistOrder.item_id).toBe(String(newChecklist.id));
    expect(newProjectOrder.context).toEqual({ project: newProject.id });
    expect(newProjectOrder.item_id).toBe(newTask.id);
  });
});
