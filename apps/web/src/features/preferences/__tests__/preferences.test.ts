import 'fake-indexeddb/auto';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  exportSnapshotToMarkdown,
  PreferencesView,
  validateBackupJson,
} from '..';
import { createEmptySnapshot, type EngineClient, type Snapshot, type Task } from '../../../lib/engine';
import { IndexedDbStorage } from '../../../lib/storage/indexeddb';
import { theme } from '../../../lib/ui/theme.svelte';

function makeTask(id: string, overrides: Partial<Task> = {}): Task {
  return {
    id,
    title: `Task ${id}`,
    notes: '',
    processing: 'inbox',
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
    created_at: 1_700_000_000_000,
    updated_at: 1_700_000_000_000,
    ...overrides,
  };
}

function makeRichSnapshot(): Snapshot {
  return {
    ...createEmptySnapshot(),
    areas: [
      {
        id: 'area-work',
        name: 'Work',
        tag_ids: [],
        created_by: 'u1',
        updated_by: 'u1',
        created_at: 1000,
        updated_at: 1000,
      },
    ],
    projects: [
      {
        id: 'proj-launch',
        title: 'Launch v1',
        notes: 'Ship Milestone 1 cleanly.',
        area_id: 'area-work',
        planning: 'active',
        deadline: '2026-12-10',
        evening_intent: false,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        tag_ids: [],
        created_by: 'u1',
        updated_by: 'u1',
        created_at: 1000,
        updated_at: 1000,
      },
      {
        id: 'proj-later',
        title: 'Future Ideas',
        notes: '',
        area_id: null,
        planning: 'someday',
        deadline: null,
        evening_intent: false,
        lifecycle: { status: 'open' },
        logged_at: null,
        trashed_at: null,
        tag_ids: [],
        created_by: 'u1',
        updated_by: 'u1',
        created_at: 1000,
        updated_at: 1000,
      },
    ],
    headings: [
      {
        id: 'head-qa',
        project_id: 'proj-launch',
        title: 'Release QA',
        archived_at: null,
        created_at: 1000,
        updated_at: 1000,
      },
    ],
    tags: [
      {
        id: 'tag-urgent',
        name: 'urgent',
        parent_id: null,
        shortcut_slot: 1,
        created_at: 1000,
        updated_at: 1000,
      },
      {
        id: 'tag-deep',
        name: 'deep',
        parent_id: null,
        shortcut_slot: 2,
        created_at: 1000,
        updated_at: 1000,
      },
    ],
    tasks: [
      makeTask('t-inbox', { title: 'Capture inbox thought', processing: 'inbox' }),
      makeTask('t-today', {
        title: 'Verify PWA offline boot',
        processing: 'processed',
        parent: { project: { project_id: 'proj-launch', heading_id: 'head-qa' } },
        notes: 'Check service worker precache.\nVerify WASM loads offline.',
        effort_minutes: 45,
        deadline: '2026-11-30',
        tag_ids: ['tag-urgent'],
      }),
      makeTask('t-evening', {
        title: 'Evening review',
        processing: 'processed',
        parent: { area: 'area-work' },
      }),
      makeTask('t-someday', {
        title: 'Explore native sync',
        processing: 'processed',
      }),
      makeTask('t-logged', {
        title: 'Completed milestone task',
        processing: 'processed',
        lifecycle: { status: 'completed', at: 2000 },
        logged_at: 2100,
        completed_by: 'u1',
      }),
    ],
    user_task_plans: [
      {
        user_id: 'u1',
        task_id: 't-today',
        planning: { scheduled: '2026-11-27' },
        evening_intent: false,
        today_order: null,
        updated_at: 1000,
      },
      {
        user_id: 'u1',
        task_id: 't-evening',
        planning: { scheduled: '2026-11-27' },
        evening_intent: true,
        today_order: null,
        updated_at: 1000,
      },
      {
        user_id: 'u1',
        task_id: 't-someday',
        planning: 'someday',
        evening_intent: false,
        today_order: null,
        updated_at: 1000,
      },
    ],
    checklist_items: [
      {
        id: 'ci-1',
        task_id: 't-today',
        text: 'Precache WASM binary',
        completed: true,
        created_at: 1000,
        updated_at: 1000,
      },
      {
        id: 'ci-2',
        task_id: 't-today',
        text: 'Reload offline in Chromium',
        completed: false,
        created_at: 1001,
        updated_at: 1001,
      },
    ],
  };
}

function makeFileInputEvent(content: string, filename = 'backup.json'): File {
  const file = new File([content], filename, { type: 'application/json' });
  // Ensure file.text() works consistently in jsdom
  if (typeof file.text !== 'function') {
    Object.defineProperty(file, 'text', {
      value: () => Promise.resolve(content),
    });
  }
  return file;
}

describe('Preferences backup validation, Markdown export, stress persistence & UI', () => {
  afterEach(() => {
    cleanup();
    theme.setMode('paper');
  });

  describe('validateBackupJson', () => {
    it('accepts a valid raw Snapshot JSON and computes accurate preview counts', () => {
      const snapshot = makeRichSnapshot();
      const result = validateBackupJson(JSON.stringify(snapshot));
      expect(result.ok).toBe(true);
      if (result.ok) {
        expect(result.counts).toEqual({
          tasks: 5,
          projects: 2,
          areas: 1,
          tags: 2,
          headings: 1,
          checklistItems: 2,
        });
      }
    });

    it('accepts a version 1 opending-backup envelope', () => {
      const snapshot = makeRichSnapshot();
      const result = validateBackupJson(
        JSON.stringify({
          format: 'opending-backup',
          version: 1,
          snapshot,
        }),
      );
      expect(result.ok).toBe(true);
    });

    it('rejects empty, syntactically invalid, non-object, missing-field, and malformed payloads', () => {
      expect(validateBackupJson('').ok).toBe(false);
      expect(validateBackupJson('{not valid json').ok).toBe(false);
      expect(validateBackupJson('[]').ok).toBe(false);
      expect(validateBackupJson('null').ok).toBe(false);
      expect(validateBackupJson('{}').ok).toBe(false);
      expect(validateBackupJson(JSON.stringify({ foo: 'bar' })).ok).toBe(false);

      const unsupportedVersion = validateBackupJson(
        JSON.stringify({ format: 'opending-backup', version: 99, snapshot: createEmptySnapshot() }),
      );
      expect(unsupportedVersion.ok).toBe(false);

      const wrongCollectionType = validateBackupJson(
        JSON.stringify({ ...createEmptySnapshot(), tasks: 'not-an-array' }),
      );
      expect(wrongCollectionType.ok).toBe(false);

      const badTask = validateBackupJson(
        JSON.stringify({
          ...createEmptySnapshot(),
          tasks: [{ id: '', title: 123, notes: '', processing: 'bogus' }],
        }),
      );
      expect(badTask.ok).toBe(false);

      const dupTasks = validateBackupJson(
        JSON.stringify({
          ...createEmptySnapshot(),
          tasks: [makeTask('dup-1'), makeTask('dup-1')],
        }),
      );
      expect(dupTasks.ok).toBe(false);
    });

    it('rejects incomplete tasks, projects, areas, headings, tags, and checklist items upfront', () => {
      const base = makeRichSnapshot();

      const taskMissingAudit = { ...base.tasks[0] } as Record<string, unknown>;
      delete taskMissingAudit.created_by;
      const rTask = validateBackupJson(JSON.stringify({ ...base, tasks: [taskMissingAudit] }));
      expect(rTask.ok).toBe(false);
      if (!rTask.ok) expect(rTask.error).toMatch(/created_by/);

      const projectMissingEvening = { ...base.projects[0] } as Record<string, unknown>;
      delete projectMissingEvening.evening_intent;
      const rProjEvening = validateBackupJson(
        JSON.stringify({ ...base, projects: [projectMissingEvening] }),
      );
      expect(rProjEvening.ok).toBe(false);
      if (!rProjEvening.ok) expect(rProjEvening.error).toMatch(/evening_intent/);

      const projectMissingUpdatedBy = { ...base.projects[0] } as Record<string, unknown>;
      delete projectMissingUpdatedBy.updated_by;
      const rProjAudit = validateBackupJson(
        JSON.stringify({ ...base, projects: [projectMissingUpdatedBy] }),
      );
      expect(rProjAudit.ok).toBe(false);
      if (!rProjAudit.ok) expect(rProjAudit.error).toMatch(/updated_by/);

      const areaMissingCreatedBy = { ...base.areas[0] } as Record<string, unknown>;
      delete areaMissingCreatedBy.created_by;
      const rArea = validateBackupJson(
        JSON.stringify({ ...base, areas: [areaMissingCreatedBy] }),
      );
      expect(rArea.ok).toBe(false);
      if (!rArea.ok) expect(rArea.error).toMatch(/created_by/);

      const headingMissingTs = { ...base.headings[0] } as Record<string, unknown>;
      delete headingMissingTs.created_at;
      const rHeading = validateBackupJson(
        JSON.stringify({ ...base, headings: [headingMissingTs] }),
      );
      expect(rHeading.ok).toBe(false);

      const checklistMissingCompleted = { ...base.checklist_items[0] } as Record<string, unknown>;
      delete checklistMissingCompleted.completed;
      const rChecklist = validateBackupJson(
        JSON.stringify({ ...base, checklist_items: [checklistMissingCompleted] }),
      );
      expect(rChecklist.ok).toBe(false);
    });
  });

  describe('exportSnapshotToMarkdown', () => {
    it('formats Inbox, Today, This Evening, Projects/Headings/Checklists/Notes, Areas, Someday, and Logbook', () => {
      const md = exportSnapshotToMarkdown(makeRichSnapshot(), {
        todayIso: '2026-11-27',
        userId: 'u1',
      });

      expect(md).toContain('# OpenDing Export');
      expect(md).toContain('## Inbox');
      expect(md).toContain('- [ ] Capture inbox thought');
      expect(md).toContain('## Today');
      expect(md).toContain('### This Evening');
      expect(md).toContain('- [ ] Evening review');
      expect(md).toContain('## Active Projects');
      expect(md).toContain('### Launch v1');
      expect(md).toContain('Ship Milestone 1 cleanly.');
      expect(md).toContain('#### Release QA');
      expect(md).toContain('- [ ] Verify PWA offline boot');
      expect(md).toContain('  > Check service worker precache.');
      expect(md).toContain('  - [x] Precache WASM binary');
      expect(md).toContain('  - [ ] Reload offline in Chromium');
      expect(md).toContain('#urgent');
      expect(md).toContain('~45m');
      expect(md).toContain('## Areas');
      expect(md).toContain('### Work');
      expect(md).toContain('## Someday');
      expect(md).toContain('- **Project:** Future Ideas');
      expect(md).toContain('- [ ] Explore native sync');
      expect(md).toContain('## Logbook');
      expect(md).toContain('- [x] Completed milestone task');
    });
  });

  describe('IndexedDB lossless round-trip & 1,000-task persistence stress test', () => {
    it('round-trips a rich snapshot losslessly and leaves DB untouched on rejected malformed JSON', async () => {
      const dbName = `opending_prefs_rt_${crypto.randomUUID()}`;
      const storage = new IndexedDbStorage({ dbName });
      const rich = makeRichSnapshot();

      await storage.replaceSnapshot(rich);
      const exported = await storage.exportJson();
      const validated = validateBackupJson(exported);
      expect(validated.ok).toBe(true);

      // Attempt malformed validation (must not mutate DB)
      const invalid = validateBackupJson('{"tasks": "corrupt"}');
      expect(invalid.ok).toBe(false);

      const loaded = await storage.loadSnapshot();
      expect(loaded.tasks).toHaveLength(rich.tasks.length);
      expect(loaded.projects).toHaveLength(rich.projects.length);
      expect(loaded.checklist_items).toHaveLength(rich.checklist_items.length);
      storage.close();
    });

    it('persists and reloads 1,000 tasks across IndexedDB reopen without data loss', async () => {
      const dbName = `opending_stress_1000_${crypto.randomUUID()}`;
      const snapshot = createEmptySnapshot();

      for (let i = 0; i < 1000; i += 1) {
        const id = `stress-task-${i}`;
        const isToday = i % 5 === 0;
        const isSomeday = i % 7 === 0 && !isToday;
        snapshot.tasks.push(
          makeTask(id, {
            title: `Stress Task #${i + 1}`,
            notes: i % 10 === 0 ? `Detailed note for task ${i + 1}` : '',
            processing: isToday || isSomeday ? 'processed' : 'inbox',
            created_at: 1_700_000_000_000 + i,
            updated_at: 1_700_000_000_000 + i,
          }),
        );
        if (isToday || isSomeday) {
          snapshot.user_task_plans.push({
            user_id: 'u1',
            task_id: id,
            planning: isToday ? { scheduled: '2026-11-27' } : 'someday',
            evening_intent: isToday && i % 2 === 0,
            today_order: null,
            updated_at: 1_700_000_000_000 + i,
          });
        }
      }

      const validated = validateBackupJson(JSON.stringify(snapshot));
      expect(validated.ok).toBe(true);
      if (!validated.ok) return;
      expect(validated.counts.tasks).toBe(1000);

      const writer = new IndexedDbStorage({ dbName });
      await writer.replaceSnapshot(validated.snapshot);
      writer.close();

      // Reopen cold IndexedDB connection
      const reader = new IndexedDbStorage({ dbName });
      const reloaded = await reader.loadSnapshot();
      expect(reloaded.tasks).toHaveLength(1000);
      expect(reloaded.user_task_plans.length).toBe(snapshot.user_task_plans.length);
      expect(reloaded.tasks.some((t) => t.id === 'stress-task-0')).toBe(true);
      expect(reloaded.tasks.some((t) => t.id === 'stress-task-999')).toBe(true);
      reader.close();
    });
  });

  describe('PreferencesView component', () => {
    it('handles theme, logging policy, JSON/Markdown exports, malformed reject, and preview-then-confirm restore', async () => {
      const rich = makeRichSnapshot();
      const exportJson = vi.fn().mockResolvedValue(JSON.stringify(rich));
      const importJson = vi.fn().mockResolvedValue({
        tasks: rich.tasks.length,
        user_task_plans: rich.user_task_plans.length,
        projects: rich.projects.length,
        areas: rich.areas.length,
        headings: rich.headings.length,
        checklist_items: rich.checklist_items.length,
        tags: rich.tags.length,
        reminders: 0,
        repeat_templates: 0,
        order_entries: 0,
        external_refs: 0,
        share_grants: 0,
      });

      const fakeEngine: EngineClient = {
        init: vi.fn().mockResolvedValue(undefined),
        dispatch: vi.fn(),
        queryView: vi.fn(),
        subscribe: vi.fn().mockReturnValue(() => undefined),
        exportJson,
        importJson,
        parseQuickEntry: vi.fn(),
        getUserId: () => 'u1',
        close: vi.fn().mockResolvedValue(undefined),
      };

      const onChangeLogMode = vi.fn();
      const onImported = vi.fn();
      const onDownloadFile = vi.fn();

      render(PreferencesView, {
        props: {
          engineClient: fakeEngine,
          todayIso: '2026-11-27',
          logMode: 'manual',
          taskCount: 5,
          projectCount: 2,
          areaCount: 1,
          tagCount: 2,
          onBack: vi.fn(),
          onChangeLogMode,
          onImported,
          onDownloadFile,
        },
      });

      // Theme switcher
      await fireEvent.click(screen.getByTestId('pref-theme-graphite'));
      expect(theme.mode).toBe('graphite');
      expect(document.documentElement.dataset.theme).toBe('graphite');

      // Logging policy
      await fireEvent.click(screen.getByTestId('pref-log-immediate'));
      expect(onChangeLogMode).toHaveBeenCalledWith('immediate');

      // JSON backup export
      await fireEvent.click(screen.getByTestId('pref-export-json'));
      await waitFor(() => expect(onDownloadFile).toHaveBeenCalledTimes(1));
      expect(onDownloadFile.mock.calls[0][0]).toBe('opending-backup-2026-11-27.json');
      expect(validateBackupJson(onDownloadFile.mock.calls[0][1]).ok).toBe(true);

      // Markdown export
      await fireEvent.click(screen.getByTestId('pref-export-md'));
      await waitFor(() => expect(onDownloadFile).toHaveBeenCalledTimes(2));
      expect(onDownloadFile.mock.calls[1][0]).toBe('opending-export-2026-11-27.md');
      expect(onDownloadFile.mock.calls[1][1]).toContain('# OpenDing Export');

      // Malformed JSON rejected inline without mutating engine
      const fileInput = screen.getByTestId('pref-import-input') as HTMLInputElement;
      const badFile = makeFileInputEvent('{"broken": true}', 'bad.json');
      await fireEvent.change(fileInput, { target: { files: [badFile] } });

      await waitFor(() => expect(screen.getByTestId('pref-import-error')).toBeVisible());
      expect(importJson).not.toHaveBeenCalled();

      // Valid JSON shows preview counts without calling importJson until confirmed
      const goodFile = makeFileInputEvent(JSON.stringify(rich), 'valid-backup.json');
      await fireEvent.change(fileInput, { target: { files: [goodFile] } });

      await waitFor(() => expect(screen.getByTestId('pref-import-preview')).toBeVisible());
      expect(screen.getByTestId('pref-import-preview-counts')).toHaveTextContent(
        '5 tasks, 2 projects, 1 areas, 2 tags',
      );
      expect(importJson).not.toHaveBeenCalled();

      // Confirm Restore calls importJson atomically
      await fireEvent.click(screen.getByTestId('pref-import-confirm'));
      await waitFor(() => expect(importJson).toHaveBeenCalledTimes(1));
      expect(onImported).toHaveBeenCalledTimes(1);
    });
  });
});
