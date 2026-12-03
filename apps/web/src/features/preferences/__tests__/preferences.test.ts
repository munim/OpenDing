import 'fake-indexeddb/auto';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  exportSnapshotToMarkdown,
  getVisibleCategories,
  groupSearchResultsByCategory,
  PreferencesView,
  resolveValidCategory,
  searchSettings,
  validateBackupJson,
} from '..';
import { createEmptySnapshot, type EngineClient, type Snapshot, type Task } from '../../../lib/engine';
import { IndexedDbStorage } from '../../../lib/storage/indexeddb';
import {
  OVERDUE_STYLE_STORAGE_KEY,
  overdueStyle,
} from '../../../lib/ui/overdueStyle.svelte';
import { theme } from '../../../lib/ui/theme.svelte';
import { viewport } from '../../../lib/ui/viewport.svelte';
import { AuthStore } from '../../auth';

const EMOJI_PATTERN = /\p{Extended_Pictographic}/u;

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
    overdueStyle.setStyle('checkbox');
    viewport.setForTest(1360);
    delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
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

      // Logging policy (General category)
      await fireEvent.click(screen.getByTestId('pref-log-immediate'));
      expect(onChangeLogMode).toHaveBeenCalledWith('immediate');

      // Switch to Data & Import category for backups and restore
      await fireEvent.click(screen.getByTestId('pref-cat-data'));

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

    it('renders 5 web categories by default, gates Desktop to desktop runtime, and uses monochrome SVGs with zero emojis', async () => {
      const baseProps = {
        engineClient: null,
        logMode: 'manual' as const,
        taskCount: 3,
        projectCount: 1,
        areaCount: 1,
        tagCount: 2,
        onBack: vi.fn(),
        onChangeLogMode: vi.fn(),
        onImported: vi.fn(),
      };

      const { container, unmount } = render(PreferencesView, { props: baseProps });

      // 5 categories on web (Desktop hidden)
      expect(screen.getByTestId('pref-cat-general')).toBeTruthy();
      expect(screen.getByTestId('pref-cat-account')).toBeTruthy();
      expect(screen.getByTestId('pref-cat-notifications')).toBeTruthy();
      expect(screen.getByTestId('pref-cat-integrations')).toBeTruthy();
      expect(screen.getByTestId('pref-cat-data')).toBeTruthy();
      expect(screen.queryByTestId('pref-cat-desktop')).toBeNull();
      expect(screen.getByTestId('pref-cat-cue-account')).toHaveTextContent('Local');

      // Zero emojis across rendered chrome and monochrome SVGs present
      expect(EMOJI_PATTERN.test(container.textContent ?? '')).toBe(false);
      expect(container.querySelectorAll('svg').length).toBeGreaterThan(5);

      // Category switching renders each category pane cleanly
      await fireEvent.click(screen.getByTestId('pref-cat-account'));
      expect(screen.getByTestId('pref-panel-account')).toBeTruthy();
      expect(screen.getByTestId('account-settings-section')).toBeTruthy();

      await fireEvent.click(screen.getByTestId('pref-cat-notifications'));
      expect(screen.getByTestId('pref-panel-notifications')).toBeTruthy();
      expect(await screen.findByTestId('push-notifications-settings')).toBeVisible();

      await fireEvent.click(screen.getByTestId('pref-cat-data'));
      expect(screen.getByTestId('pref-panel-data')).toBeTruthy();
      expect(screen.getByTestId('pref-connection-status')).toHaveTextContent('Online');
      unmount();

      // Desktop runtime unlocks Desktop category + update badge cue
      render(PreferencesView, {
        props: {
          ...baseProps,
          showDesktopHotkeys: true,
          showDesktopUpdater: true,
          updateAvailable: true,
          initialCategory: 'desktop',
        },
      });

      expect(screen.getByTestId('pref-cat-desktop')).toBeTruthy();
      expect(screen.getByTestId('pref-cat-cue-desktop')).toHaveTextContent('Update available');
      expect(screen.getByTestId('pref-panel-desktop')).toBeTruthy();
      expect(await screen.findByTestId('desktop-hotkey-settings')).toBeVisible();
      expect(await screen.findByTestId('desktop-updater-settings')).toBeVisible();
    });

    it('renders compact expandable integration rows with status pills and accessible aria attributes', async () => {
      const store = new AuthStore();
      store.mode = 'authenticated';
      store.user = {
        id: 'u1',
        email: 'alex@example.com',
        username: 'alex',
        display_name: 'Alex',
        role: 'member',
        scopes: ['read', 'write_tasks', 'sync'],
        actor_type: 'human',
        forbid_hard_delete: false,
        totp_enabled: true,
        passkey_count: 1,
      };
      store.tokens = [
        {
          id: 'pat-1',
          name: 'MCP Agent',
          token_prefix: 'od_pat_abc',
          scopes: ['mcp', 'read'],
          last_used_at: null,
          expires_at: null,
          created_at: 1000,
        },
      ];

      render(PreferencesView, {
        props: {
          engineClient: null,
          logMode: 'manual',
          taskCount: 0,
          projectCount: 0,
          areaCount: 0,
          tagCount: 0,
          onBack: vi.fn(),
          onChangeLogMode: vi.fn(),
          onImported: vi.fn(),
          initialCategory: 'integrations',
          authStore: store,
          integrationStatuses: {
            calendar: { label: 'Connected', tone: 'ok' },
          },
        },
      });

      expect(screen.getByTestId('pref-cat-cue-account')).toHaveTextContent('Signed in');
      expect(screen.getByTestId('integration-status-calendar')).toHaveTextContent('Connected');
      expect(screen.getByTestId('integration-status-mcp')).toHaveTextContent('Enabled');
      expect(screen.getByTestId('integration-status-webhooks')).toHaveTextContent('Not configured');
      expect(screen.getByTestId('integration-status-email')).toHaveTextContent('Not configured');

      // All 4 rows start collapsed
      for (const key of ['calendar', 'mcp', 'webhooks', 'email'] as const) {
        const toggle = screen.getByTestId(`integration-toggle-${key}`);
        expect(toggle).toHaveAttribute('aria-expanded', 'false');
        expect(toggle).toHaveAttribute('aria-controls', `integration-panel-${key}`);
        expect(screen.queryByTestId(`integration-panel-${key}`)).toBeNull();
      }

      // Clicking MCP row expands its configuration inline and collapses on second click
      const mcpToggle = screen.getByTestId('integration-toggle-mcp');
      await fireEvent.click(mcpToggle);
      expect(mcpToggle).toHaveAttribute('aria-expanded', 'true');
      expect(screen.getByTestId('integration-panel-mcp')).toBeTruthy();
      expect(await screen.findByTestId('mcp-settings-section')).toBeVisible();

      await fireEvent.click(mcpToggle);
      expect(mcpToggle).toHaveAttribute('aria-expanded', 'false');
      expect(screen.queryByTestId('integration-panel-mcp')).toBeNull();

      // Clicking Email row expands EmailSettings inline
      const emailToggle = screen.getByTestId('integration-toggle-email');
      await fireEvent.click(emailToggle);
      expect(emailToggle).toHaveAttribute('aria-expanded', 'true');
      expect(await screen.findByTestId('email-settings-section')).toBeVisible();
    });

    it('filters settings across all categories via search, handles empty/whitespace states, and restores category on clear', async () => {
      render(PreferencesView, {
        props: {
          engineClient: null,
          logMode: 'manual',
          taskCount: 1,
          projectCount: 1,
          areaCount: 0,
          tagCount: 0,
          onBack: vi.fn(),
          onChangeLogMode: vi.fn(),
          onImported: vi.fn(),
          showDesktopHotkeys: true,
        },
      });

      const searchInput = screen.getByTestId('preferences-search') as HTMLInputElement;

      // Whitespace-only query keeps active category view
      await fireEvent.input(searchInput, { target: { value: '   ' } });
      expect(screen.getByTestId('pref-panel-general')).toBeTruthy();
      expect(screen.queryByTestId('preferences-search-results')).toBeNull();

      // Case-insensitive keyword search across categories: 2FA -> Account & Security
      await fireEvent.input(searchInput, { target: { value: '2FA' } });
      expect(screen.getByTestId('pref-search-group-account')).toBeTruthy();
      expect(screen.getByTestId('account-settings-section')).toBeTruthy();

      // Search "webhook" -> Integrations
      await fireEvent.input(searchInput, { target: { value: 'webhook' } });
      expect(screen.getByTestId('pref-search-group-integrations')).toBeTruthy();
      expect(screen.getByTestId('integration-toggle-webhooks')).toBeTruthy();

      // Search "hotkey" -> Desktop (enabled via showDesktopHotkeys)
      await fireEvent.input(searchInput, { target: { value: 'hotkey' } });
      expect(screen.getByTestId('pref-search-group-desktop')).toBeTruthy();
      expect(await screen.findByTestId('desktop-hotkey-settings')).toBeVisible();

      // Non-matching query shows clean empty state with reset button
      await fireEvent.input(searchInput, { target: { value: 'xyznonexistent' } });
      expect(screen.getByTestId('preferences-search-empty')).toBeTruthy();

      // Clearing search returns to previously selected General category
      await fireEvent.click(screen.getByTestId('preferences-search-reset'));
      expect(searchInput.value).toBe('');
      expect(screen.getByTestId('pref-panel-general')).toBeTruthy();
    });

    it('supports modal presentation with dialog semantics, Escape close, backdrop click, close button, and unmount cleanup', async () => {
      const onClose = vi.fn();
      const onBack = vi.fn();

      const { unmount } = render(PreferencesView, {
        props: {
          engineClient: null,
          logMode: 'manual',
          taskCount: 0,
          projectCount: 0,
          areaCount: 0,
          tagCount: 0,
          onBack,
          onClose,
          onChangeLogMode: vi.fn(),
          onImported: vi.fn(),
          presentation: 'modal',
        },
      });

      const dialog = screen.getByRole('dialog', { name: 'Preferences' });
      expect(dialog).toHaveAttribute('aria-modal', 'true');
      expect(dialog).toHaveAttribute('data-presentation', 'modal');

      // Clicking inside dialog does not close
      await fireEvent.click(dialog);
      expect(onClose).not.toHaveBeenCalled();

      // Clicking backdrop closes modal
      await fireEvent.click(screen.getByTestId('preferences-backdrop'));
      expect(onClose).toHaveBeenCalledTimes(1);

      // Clicking close button closes modal
      await fireEvent.click(screen.getByTestId('preferences-close'));
      expect(onClose).toHaveBeenCalledTimes(2);

      // Pressing Escape closes modal
      await fireEvent.keyDown(window, { key: 'Escape' });
      expect(onClose).toHaveBeenCalledTimes(3);

      // Unmount cleans up window Escape listener
      unmount();
      await fireEvent.keyDown(window, { key: 'Escape' });
      expect(onClose).toHaveBeenCalledTimes(3);
    });

    it('contains modal focus and restores the opener on unmount', async () => {
      const opener = document.body.appendChild(document.createElement('button'));
      opener.focus();
      try {
        const { unmount } = render(PreferencesView, {
          props: {
            presentation: 'modal',
            engineClient: null,
            logMode: 'manual',
            taskCount: 0,
            projectCount: 0,
            areaCount: 0,
            tagCount: 0,
            onBack: vi.fn(),
            onChangeLogMode: vi.fn(),
            onImported: vi.fn(),
          },
        });
        const dialog = screen.getByRole('dialog', { name: 'Preferences' });
        expect(dialog).toHaveFocus();
        await fireEvent.keyDown(dialog, { key: 'Tab' });
        const first = document.activeElement!;
        await fireEvent.keyDown(first, { key: 'Tab', shiftKey: true });
        expect(dialog.contains(document.activeElement)).toBe(true);
        expect(first).not.toHaveFocus();
        await fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
        expect(first).toHaveFocus();
        unmount();
        expect(opener).toHaveFocus();
      } finally {
        opener.remove();
      }
    });

    it('clears active search on first Escape when search input is focused and closes modal on second Escape', async () => {
      const onClose = vi.fn();

      render(PreferencesView, {
        props: {
          engineClient: null,
          logMode: 'manual',
          taskCount: 0,
          projectCount: 0,
          areaCount: 0,
          tagCount: 0,
          onBack: vi.fn(),
          onClose,
          onChangeLogMode: vi.fn(),
          onImported: vi.fn(),
          presentation: 'modal',
        },
      });

      const searchInput = screen.getByTestId('preferences-search') as HTMLInputElement;
      searchInput.focus();
      await fireEvent.input(searchInput, { target: { value: 'webhook' } });
      expect(screen.getByTestId('pref-search-group-integrations')).toBeTruthy();

      // First Escape clears search without closing modal
      await fireEvent.keyDown(searchInput, { key: 'Escape' });
      expect(onClose).not.toHaveBeenCalled();
      expect(searchInput.value).toBe('');
      expect(screen.queryByTestId('preferences-search-results')).toBeNull();
      expect(screen.getByTestId('pref-panel-general')).toBeTruthy();

      // Second Escape closes modal
      await fireEvent.keyDown(searchInput, { key: 'Escape' });
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    it('jumps to the selected category and clears search when clicking Open <Category>', async () => {
      render(PreferencesView, {
        props: {
          engineClient: null,
          logMode: 'manual',
          taskCount: 0,
          projectCount: 0,
          areaCount: 0,
          tagCount: 0,
          onBack: vi.fn(),
          onChangeLogMode: vi.fn(),
          onImported: vi.fn(),
        },
      });

      const searchInput = screen.getByTestId('preferences-search') as HTMLInputElement;
      await fireEvent.input(searchInput, { target: { value: 'webhook' } });
      expect(screen.getByTestId('pref-search-group-integrations')).toBeTruthy();

      await fireEvent.click(screen.getByRole('button', { name: 'Open Integrations' }));
      expect(searchInput.value).toBe('');
      expect(screen.queryByTestId('preferences-search-results')).toBeNull();
      expect(screen.getByTestId('pref-panel-integrations')).toBeTruthy();
      expect(screen.getByTestId('pref-cat-integrations')).toHaveAttribute('aria-selected', 'true');
    });

    it('renders mobile full-screen sheet navigation with a single close button at <= 780px', () => {
      viewport.setForTest(390);
      const onClose = vi.fn();

      render(PreferencesView, {
        props: {
          engineClient: null,
          logMode: 'manual',
          taskCount: 0,
          projectCount: 0,
          areaCount: 0,
          tagCount: 0,
          onBack: vi.fn(),
          onClose,
          onChangeLogMode: vi.fn(),
          onImported: vi.fn(),
          presentation: 'modal',
        },
      });

      const closeButtons = screen.getAllByRole('button', { name: 'Close Preferences' });
      expect(closeButtons).toHaveLength(1);
      expect(screen.getByTestId('pref-cat-account')).toHaveTextContent('Account');
      expect(screen.getByTestId('pref-cat-data')).toHaveTextContent('Data');
    });

    it('renders Overdue Style radiogroup with live wireframe previews, persists selection, and responds to keyboard and search', async () => {
      const originalLocalStorageDesc = Object.getOwnPropertyDescriptor(window, 'localStorage');
      const memoryMap = new Map<string, string>();
      Object.defineProperty(window, 'localStorage', {
        configurable: true,
        writable: true,
        value: {
          getItem: (key: string) => (memoryMap.has(key) ? memoryMap.get(key)! : null),
          setItem: (key: string, value: string) => {
            memoryMap.set(key, String(value));
          },
          removeItem: (key: string) => {
            memoryMap.delete(key);
          },
          clear: () => {
            memoryMap.clear();
          },
          key: (index: number) => Array.from(memoryMap.keys())[index] ?? null,
          get length() {
            return memoryMap.size;
          },
        } satisfies Storage,
      });

      try {
        render(PreferencesView, {
          props: {
            engineClient: null,
            logMode: 'manual',
            taskCount: 2,
            projectCount: 1,
            areaCount: 0,
            tagCount: 0,
            onBack: vi.fn(),
            onChangeLogMode: vi.fn(),
            onImported: vi.fn(),
          },
        });

        const section = screen.getByTestId('pref-section-overdue-style');
        expect(section).toBeTruthy();
        expect(EMOJI_PATTERN.test(section.textContent ?? '')).toBe(false);

        const group = screen.getByRole('radiogroup', { name: 'Overdue style' });
        expect(group).toHaveClass('segmented');
        expect(group).not.toHaveClass('segmented-2');

        const checkboxOpt = screen.getByTestId('pref-overdue-style-checkbox');
        const sublineOpt = screen.getByTestId('pref-overdue-style-subline');
        const sectionOpt = screen.getByTestId('pref-overdue-style-section');
        expect(checkboxOpt).toHaveAttribute('role', 'radio');
        expect(checkboxOpt).toHaveAttribute('aria-checked', 'true');
        expect(checkboxOpt).toHaveTextContent('Checkbox & Age');
        expect(checkboxOpt).toHaveTextContent('Default');
        expect(screen.getByTestId('pref-overdue-preview-checkbox')).toHaveTextContent('2d');

        expect(sublineOpt).toHaveAttribute('role', 'radio');
        expect(sublineOpt).toHaveAttribute('aria-checked', 'false');
        expect(sublineOpt).toHaveTextContent('Sub-line Context');
        expect(screen.getByTestId('pref-overdue-preview-subline')).toHaveTextContent('2d ago');

        expect(sectionOpt).toHaveAttribute('role', 'radio');
        expect(sectionOpt).toHaveAttribute('aria-checked', 'false');
        expect(sectionOpt).toHaveTextContent('Carried Over Section');
        const sectionPreview = screen.getByTestId('pref-overdue-preview-section');
        expect(sectionPreview).toHaveTextContent('Carried over');
        expect(sectionPreview).toHaveTextContent('Reschedule');
        expect(sectionPreview).toHaveTextContent('Nov 30');
        expect(sectionPreview.querySelector('svg')).not.toBeNull();
        expect(screen.getByTestId('pref-active-overdue-style')).toHaveTextContent('Checkbox & Age');

        // Clicking Carried Over Section updates store and localStorage live
        await fireEvent.click(sectionOpt);
        expect(overdueStyle.style).toBe('section');
        expect(window.localStorage.getItem(OVERDUE_STYLE_STORAGE_KEY)).toBe('section');
        expect(sectionOpt).toHaveAttribute('aria-checked', 'true');
        expect(checkboxOpt).toHaveAttribute('aria-checked', 'false');
        expect(sublineOpt).toHaveAttribute('aria-checked', 'false');
        expect(screen.getByTestId('pref-active-overdue-style')).toHaveTextContent(
          'Carried Over Section',
        );

        // Keyboard arrow navigation cycles cleanly across all 3 cards
        sectionOpt.focus();
        await fireEvent.keyDown(sectionOpt, { key: 'ArrowRight' });
        expect(overdueStyle.style).toBe('checkbox');
        expect(checkboxOpt).toHaveAttribute('aria-checked', 'true');
        expect(document.activeElement).toBe(checkboxOpt);

        await fireEvent.keyDown(checkboxOpt, { key: 'ArrowRight' });
        expect(overdueStyle.style).toBe('subline');
        expect(sublineOpt).toHaveAttribute('aria-checked', 'true');
        expect(document.activeElement).toBe(sublineOpt);

        await fireEvent.keyDown(sublineOpt, { key: 'ArrowRight' });
        expect(overdueStyle.style).toBe('section');
        expect(sectionOpt).toHaveAttribute('aria-checked', 'true');
        expect(document.activeElement).toBe(sectionOpt);

        await fireEvent.keyDown(sectionOpt, { key: 'ArrowLeft' });
        expect(overdueStyle.style).toBe('subline');
        expect(sublineOpt).toHaveAttribute('aria-checked', 'true');
        expect(document.activeElement).toBe(sublineOpt);

        // Preferences search finds Overdue Style under General
        const searchInput = screen.getByTestId('preferences-search') as HTMLInputElement;
        await fireEvent.input(searchInput, { target: { value: 'reschedule' } });
        expect(screen.getByTestId('pref-search-group-general')).toBeTruthy();
        expect(screen.getByTestId('pref-section-overdue-style')).toBeTruthy();
      } finally {
        if (originalLocalStorageDesc) {
          Object.defineProperty(window, 'localStorage', originalLocalStorageDesc);
        }
      }
    });
  });

  describe('settingsCatalog search & category helpers', () => {
    it('matches key preference terms across categories and respects desktop runtime gating', () => {
      expect(getVisibleCategories(false).map((c) => c.id)).toEqual([
        'general',
        'account',
        'notifications',
        'integrations',
        'data',
      ]);
      expect(getVisibleCategories(true).map((c) => c.id)).toEqual([
        'general',
        'account',
        'notifications',
        'integrations',
        'data',
        'desktop',
      ]);

      expect(resolveValidCategory('desktop', false)).toBe('general');
      expect(resolveValidCategory('desktop', true)).toBe('desktop');

      expect(searchSettings('theme', false).some((e) => e.id === 'appearance')).toBe(true);
      expect(searchSettings('logging', false).some((e) => e.id === 'logging')).toBe(true);
      for (const term of [
        'overdue',
        'checkbox',
        'age',
        'sub-line',
        'subline',
        'amber',
        'carried over',
        'section',
        'reschedule',
      ]) {
        expect(searchSettings(term, false).some((e) => e.id === 'overdue-style')).toBe(true);
      }
      expect(searchSettings('2FA', false).some((e) => e.id === 'account')).toBe(true);
      expect(searchSettings('passkey', false).some((e) => e.id === 'account')).toBe(true);
      expect(searchSettings('webhook', false).some((e) => e.id === 'webhooks')).toBe(true);
      expect(searchSettings('calendar', false).some((e) => e.id === 'calendar')).toBe(true);
      expect(searchSettings('import', false).some((e) => e.id === 'import')).toBe(true);
      expect(searchSettings('hotkey', false)).toHaveLength(0);
      expect(searchSettings('hotkey', true).some((e) => e.id === 'desktop-hotkeys')).toBe(true);
      expect(groupSearchResultsByCategory('   ', true)).toHaveLength(0);
    });
  });
});
