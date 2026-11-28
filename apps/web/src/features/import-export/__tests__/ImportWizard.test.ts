import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { describe, expect, it, vi } from 'vitest';
import { createEmptySnapshot, type EngineClient, type Snapshot } from '../../../lib/engine/client';
import { detectImportFormat, ImportWizard } from '../index';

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
});
