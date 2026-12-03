import { expect, test, type Download, type Page } from '@playwright/test';

const THEMES = ['paper', 'graphite'] as const;

interface NodeBufferCtor {
  from(input: string | Uint8Array, encoding?: string): Uint8Array;
  concat(list: Uint8Array[]): Uint8Array;
}

const NodeBuffer = (globalThis as unknown as { Buffer: NodeBufferCtor }).Buffer;

function utf8Buffer(text: string): never {
  return NodeBuffer.from(text, 'utf8') as unknown as never;
}

async function readDownloadText(download: Download): Promise<string> {
  const stream = await download.createReadStream();
  const chunks: Uint8Array[] = [];
  for await (const chunk of stream as AsyncIterable<Uint8Array | string>) {
    chunks.push(typeof chunk === 'string' ? NodeBuffer.from(chunk, 'utf8') : chunk);
  }
  return new TextDecoder().decode(NodeBuffer.concat(chunks));
}

interface ErrorCollector {
  consoleErrors: string[];
  pageErrors: string[];
}

function attachErrorCollector(page: Page): ErrorCollector {
  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];
  page.on('console', (msg) => {
    if (msg.type() === 'error') {
      consoleErrors.push(msg.text());
    }
  });
  page.on('pageerror', (err) => {
    pageErrors.push(err.message);
  });
  return { consoleErrors, pageErrors };
}

async function assertZeroOverflowAndNoDialogs(page: Page): Promise<void> {
  const metrics = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
    dialogCount: document.querySelectorAll('dialog').length,
  }));
  expect(metrics.scrollWidth).toBeLessThanOrEqual(metrics.innerWidth);
  expect(metrics.dialogCount).toBe(0);
}

async function waitForServiceWorkerReady(page: Page): Promise<void> {
  await page.evaluate(async () => {
    if (!('serviceWorker' in navigator)) {
      throw new Error('ServiceWorker API unavailable');
    }
    const reg = await navigator.serviceWorker.ready;
    if (!reg.active) {
      throw new Error('ServiceWorker registration has no active worker');
    }
  });
  // Wait for clients.claim() so the page is actively controlled before going offline.
  await expect
    .poll(async () => page.evaluate(() => Boolean(navigator.serviceWorker.controller)), {
      timeout: 10_000,
    })
    .toBe(true);
}

async function openPreferences(page: Page, isPhone: boolean): Promise<void> {
  if (isPhone) {
    await page.getByTestId('mtab-lists').click();
    await expect(page.getByTestId('mobile-lists-drawer')).toBeVisible();
    await page.getByTestId('drawer-prefs-btn').click();
  } else {
    await page.getByTestId('surface-options-trigger').click();
    await expect(page.getByTestId('options-surface')).toBeVisible();
    await page.getByTestId('open-preferences-view').click();
  }
  await expect(page.getByTestId('preferences-view')).toBeVisible();
}

async function navigateBuiltIn(
  page: Page,
  isPhone: boolean,
  view: 'inbox' | 'today' | 'upcoming' | 'anytime' | 'someday' | 'logbook' | 'trash',
): Promise<void> {
  if (isPhone) {
    if (view === 'inbox' || view === 'today' || view === 'upcoming') {
      await page.getByTestId(`mtab-${view}`).click();
    } else {
      await page.getByTestId('mtab-lists').click();
      await expect(page.getByTestId('mobile-lists-drawer')).toBeVisible();
      await page.getByTestId(`drawer-nav-${view}`).click();
    }
  } else {
    await page.getByTestId(`nav-${view}`).click();
  }
}

function makeUuid(seq: number): string {
  return `00000000-0000-4000-8000-${String(seq).padStart(12, '0')}`;
}

function build1000TaskBackupJson(todayIso: string, userId: string): string {
  const tasks = [];
  const plans = [];
  const baseTs = 1_700_000_000_000;

  for (let i = 0; i < 1000; i += 1) {
    const id = makeUuid(i + 1);
    const inToday = i < 120;
    const inSomeday = i >= 120 && i < 200;
    const processing = inToday || inSomeday ? 'processed' : 'inbox';

    tasks.push({
      id,
      title: `Stress Item #${i + 1}`,
      notes: i % 25 === 0 ? `Stress benchmark note for item ${i + 1}` : '',
      processing,
      parent: null,
      deadline: null,
      effort_minutes: i % 10 === 0 ? 15 : null,
      lifecycle: { status: 'open' },
      logged_at: null,
      trashed_at: null,
      assignee_id: null,
      created_by: userId,
      updated_by: userId,
      completed_by: null,
      repeat_occurrence: null,
      source_url: null,
      tag_ids: [],
      created_at: baseTs + i,
      updated_at: baseTs + i,
    });

    if (inToday || inSomeday) {
      plans.push({
        user_id: userId,
        task_id: id,
        planning: inToday ? { scheduled: todayIso } : 'someday',
        evening_intent: inToday && i >= 100,
        today_order: null,
        updated_at: baseTs + i,
      });
    }
  }

  return JSON.stringify({
    tasks,
    user_task_plans: plans,
    projects: [],
    areas: [],
    headings: [],
    checklist_items: [],
    tags: [],
    reminders: [],
    repeat_templates: [],
    order_entries: [],
    external_refs: [],
    share_grants: [],
  });
}

test.describe('Milestone 1 Exit Gate', () => {
  test('PWA manifest, offline cold boot via Service Worker, offline CRUD + persistence, and offline /quick-entry', async ({
    page,
    context,
  }, testInfo) => {
    const isPhone = testInfo.project.name === 'phone';
    const errors = attachErrorCollector(page);

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    // Verify installable manifest & icons are served cleanly
    const manifestMeta = await page.evaluate(async () => {
      const link = document.querySelector<HTMLLinkElement>('link[rel="manifest"]');
      const href = link?.getAttribute('href') ?? '';
      const res = await fetch(href);
      const json = await res.json();
      const iconChecks = await Promise.all(
        (json.icons as Array<{ src: string }>).map(async (icon) => {
          const iconRes = await fetch(icon.src);
          return { src: icon.src, ok: iconRes.ok };
        }),
      );
      return { href, status: res.status, json, iconChecks };
    });

    expect(manifestMeta.href).toBe('/manifest.webmanifest');
    expect(manifestMeta.status).toBe(200);
    expect(manifestMeta.json.name).toBe('OpenDing');
    expect(manifestMeta.json.display).toBe('standalone');
    expect(manifestMeta.iconChecks.every((item) => item.ok)).toBe(true);

    const precache = await page.request.get('/sw-precache.json');
    expect(precache.ok()).toBe(true);
    const { urls } = (await precache.json()) as { urls: string[] };
    for (const chunk of [
      'FirstRunWelcomeModal', 'TaskEditorCard', 'MobileTaskEditor', 'TagPicker',
      'ChecklistEditor', 'MarkdownNotes', 'UpcomingView', 'AnytimeView',
    ]) {
      expect(urls).toEqual(expect.arrayContaining([
        expect.stringMatching(new RegExp(`^/assets/${chunk}-[^/]+\\.js$`)),
        expect.stringMatching(new RegExp(`^/assets/${chunk}-[^/]+\\.css$`)),
      ]));
    }
    expect(urls.filter((url) => /^\/assets\/(PreferencesView|AuthScreen|ImportWizard|MobileProjectNotesPreview)-/.test(url))).toEqual([]);

    // Wait for SW precache + active controller
    await waitForServiceWorkerReady(page);

    // Go completely offline and cold-reload the page
    await context.setOffline(true);
    try {
      await page.reload({ waitUntil: 'domcontentloaded' });
      await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
      await expect(page.getByTestId('offline-status-badge')).toBeVisible();
      await assertZeroOverflowAndNoDialogs(page);

      // These views now use separate chunks; the install must cover their first offline visit.
      await navigateBuiltIn(page, isPhone, 'upcoming');
      await expect(page.getByTestId('upcoming-view')).toBeAttached();
      if (isPhone) await expect(page.getByTestId('mobile-upcoming-strip')).toBeVisible();
      await navigateBuiltIn(page, isPhone, 'anytime');
      await expect(page.getByTestId('anytime-view')).toBeVisible();

      // Full CRUD completely offline: capture task, verify visible, complete it
      await navigateBuiltIn(page, isPhone, 'inbox');
      await expect(page.getByTestId('inbox-view')).toBeVisible();

      if (isPhone) {
        await page.getByTestId('mtab-add').click();
        await expect(page.getByTestId('qe-card')).toBeVisible();
        await page.getByTestId('mob-quick-entry-input').fill('Offline resilient task');
        await page.getByTestId('mob-quick-entry-submit').click();
        await expect(page.getByTestId('qe-card')).toBeHidden();
      } else {
        await page.getByTestId('dock-new-task').click();
        await expect(page.getByTestId('qe-card')).toBeVisible();
        await page.getByTestId('qe-title').fill('Offline resilient task');
        await page.getByTestId('qe-save').click();
        await expect(page.getByTestId('qe-card')).toBeHidden();
      }
      await expect(page.getByTestId('inbox-view')).toContainText('Offline resilient task');

      // Reload a second time STILL offline to prove IndexedDB + SW durability
      await page.reload({ waitUntil: 'domcontentloaded' });
      await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
      await navigateBuiltIn(page, isPhone, 'inbox');
      await expect(page.getByTestId('inbox-view')).toContainText('Offline resilient task');

      const offlineRow = page
        .getByTestId('engine-task-row')
        .filter({ hasText: 'Offline resilient task' })
        .first();

      // The first task editor open must work without having loaded it online.
      if (isPhone) {
        const taskTitle = offlineRow.getByText('Offline resilient task');
        await taskTitle.click();
        await taskTitle.click();
        await expect(page.getByTestId('inline-task-editor')).toBeVisible();
        await page.getByTestId('inline-task-editor-done').click();
      } else {
        await offlineRow.dblclick();
        await expect(page.getByTestId('task-editor-card')).toBeVisible();
        await page.keyboard.press('Escape');
      }

      await offlineRow.locator('button.chk, button.mob-chk').first().click();

      // Verify /quick-entry also boots and commits completely offline
      await page.goto('/quick-entry', { waitUntil: 'domcontentloaded' });
      await expect(page.getByTestId('qe-card')).toBeVisible();
      await page.getByTestId('qe-title').fill('Offline Quick Entry task ');
      await page.getByTestId('qe-save').click();
      await expect(page.getByTestId('qe-standalone-stage')).toHaveAttribute('data-committed', '1');

      await page.goto('/', { waitUntil: 'domcontentloaded' });
      await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
      await navigateBuiltIn(page, isPhone, 'inbox');
      await expect(page.getByTestId('inbox-view')).toContainText('Offline Quick Entry task');
    } finally {
      await context.setOffline(false);
    }

    expect(errors.consoleErrors).toEqual([]);
    expect(errors.pageErrors).toEqual([]);
  });

  test('full M1 workflow, Preferences lossless JSON export/malformed-reject/restore, and Markdown export', async ({
    page,
  }, testInfo) => {
    const isPhone = testInfo.project.name === 'phone';
    const errors = attachErrorCollector(page);

    // 1. Quick Entry: token absorption + "+ Next" rapid capture + paste burst
    await page.goto('/quick-entry');
    await expect(page.getByTestId('qe-card')).toBeVisible();

    const qeTitle = page.getByTestId('qe-title');
    await qeTitle.fill('Ship release checklist #release #qa ~30m tonight ');
    await expect(page.getByTestId('qe-when-pill')).toContainText(/Evening/i);
    await page.getByTestId('qe-save-next').click();
    await expect(page.getByTestId('qe-session-chip')).toHaveText('✓ 1 captured');
    await expect(qeTitle).toHaveValue('');

    // Paste multi-line burst into Quick Entry
    await qeTitle.evaluate((el) => {
      const dt = new DataTransfer();
      dt.setData('text/plain', 'Burst alpha\nBurst beta');
      el.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    await expect(page.getByTestId('qe-burst-bar')).toBeVisible();
    await page.getByTestId('qe-burst-create').click();
    await expect(page.getByTestId('qe-standalone-stage')).toHaveAttribute('data-committed', '3');

    // 2. Return to main workspace and verify Today/Evening + Inbox
    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
    await assertZeroOverflowAndNoDialogs(page);

    await expect(page.getByTestId('today-view')).toBeVisible();
    await expect(page.getByTestId('this-evening-section')).toContainText('Ship release checklist');

    // Verify Inbox received paste burst items
    await navigateBuiltIn(page, isPhone, 'inbox');
    await expect(page.getByTestId('inbox-view')).toContainText('Burst alpha');
    await expect(page.getByTestId('inbox-view')).toContainText('Burst beta');

    // Capture a task for checklists + markdown notes + full lifecycle
    if (isPhone) {
      await page.getByTestId('mtab-add').click();
      await expect(page.getByTestId('qe-card')).toBeVisible();
      await page.getByTestId('mob-quick-entry-input').fill('Verify export pipeline');
      await page.getByTestId('mob-quick-entry-submit').click();
      await expect(page.getByTestId('qe-card')).toBeHidden();
    } else {
      await page.getByTestId('dock-new-task').click();
      await expect(page.getByTestId('qe-card')).toBeVisible();
      await page.getByTestId('qe-title').fill('Verify export pipeline');
      await page.getByTestId('qe-save').click();
      await expect(page.getByTestId('qe-card')).toBeHidden();
    }
    await expect(page.getByTestId('inbox-view')).toContainText('Verify export pipeline');

    // Expand task to add Markdown notes & checklist item
    const pipelineRow = page
      .getByTestId('engine-task-row')
      .filter({ hasText: 'Verify export pipeline' })
      .first();
    if (isPhone) {
      await pipelineRow.getByText('Verify export pipeline').click();
      await pipelineRow.getByText('Verify export pipeline').click();
      await expect(page.getByTestId('inline-task-editor')).toBeVisible();
    } else {
      await pipelineRow.dblclick();
      await expect(page.getByTestId('task-editor-card')).toBeVisible();
    }

    // Add Markdown notes inside editor unconditionally
    const notesEl = page.getByTestId('task-editor-notes');
    await expect(notesEl).toBeVisible();
    await notesEl.click();
    const notesInput = page.locator('[data-testid="task-editor-notes"] textarea');
    await expect(notesInput).toBeVisible();
    await notesInput.fill('**Export** check with `JSON` & `.md`');
    await notesInput.blur();

    // Add a checklist item inside editor unconditionally
    const checklistInput = page.getByTestId('checklist-add-input');
    await expect(checklistInput).toBeVisible();
    await checklistInput.fill('Confirm JSON round-trip');
    await checklistInput.press('Enter');
    await expect(page.getByTestId('checklist-progress-count')).toContainText('0/1');

    // Close editor
    if (isPhone) {
      await page.getByTestId('inline-task-editor-done').click();
      await expect(page.getByTestId('inline-task-editor')).toBeHidden();
    } else {
      await page.keyboard.press('Escape');
      await expect(page.getByTestId('task-editor-card')).toBeHidden();
    }

    // Visit Upcoming, Anytime, Someday, Logbook, Trash cleanly
    for (const view of ['upcoming', 'anytime', 'someday', 'logbook', 'trash'] as const) {
      await navigateBuiltIn(page, isPhone, view);
      await assertZeroOverflowAndNoDialogs(page);
    }

    // Complete a task in Today — immediately logs to Logbook in default immediate mode
    await navigateBuiltIn(page, isPhone, 'today');
    const eveningRow = page
      .getByTestId('engine-task-row')
      .filter({ hasText: 'Ship release checklist' })
      .first();
    await eveningRow.locator('button.chk, button.mob-chk').first().click();
    await expect(eveningRow).toHaveCount(0);

    // 3. Open Preferences & Data Hub
    await openPreferences(page, isPhone);
    await assertZeroOverflowAndNoDialogs(page);

    // Switch theme to Graphite Dark and back to Calm Paper
    await page.getByTestId('pref-theme-graphite').click();
    await expect
      .poll(() => page.evaluate(() => document.documentElement.dataset.theme))
      .toBe('graphite');
    await page.getByTestId('pref-theme-paper').click();
    await expect
      .poll(() => page.evaluate(() => document.documentElement.dataset.theme))
      .toBe('paper');

    // Switch logging policy (defaults to immediate)
    await expect(page.getByTestId('pref-active-log-mode')).toHaveText('immediate');
    await page.getByTestId('pref-log-manual').click();
    await expect(page.getByTestId('pref-active-log-mode')).toHaveText('manual');
    await page.getByTestId('pref-log-immediate').click();
    await expect(page.getByTestId('pref-active-log-mode')).toHaveText('immediate');

    // Switch to Data & Import category for backup export/restore
    await page.getByTestId('pref-cat-data').click();
    await expect(page.getByTestId('pref-panel-data')).toBeVisible();

    // Export JSON Backup and inspect downloaded bytes
    const [jsonDownload] = await Promise.all([
      page.waitForEvent('download'),
      page.getByTestId('pref-export-json').click(),
    ]);
    expect(jsonDownload.suggestedFilename()).toMatch(/^opending-backup-\d{4}-\d{2}-\d{2}\.json$/);
    const exportedJsonText = await readDownloadText(jsonDownload);
    const parsedExport = JSON.parse(exportedJsonText) as { tasks: Array<{ title: string }> };
    expect(parsedExport.tasks.some((t) => t.title === 'Verify export pipeline')).toBe(true);
    expect(parsedExport.tasks.some((t) => t.title === 'Burst alpha')).toBe(true);

    // Export Markdown (.md) and inspect structure
    const [mdDownload] = await Promise.all([
      page.waitForEvent('download'),
      page.getByTestId('pref-export-md').click(),
    ]);
    expect(mdDownload.suggestedFilename()).toMatch(/^opending-export-\d{4}-\d{2}-\d{2}\.md$/);
    const exportedMd = await readDownloadText(mdDownload);
    expect(exportedMd).toContain('# OpenDing Export');
    expect(exportedMd).toContain('## Inbox');
    expect(exportedMd).toContain('## Today');
    expect(exportedMd).toContain('## Active Projects');
    expect(exportedMd).toContain('## Logbook');
    expect(exportedMd).toContain('Verify export pipeline');

    // Reject malformed JSON atomically WITHOUT mutating existing state
    await page.getByTestId('pref-import-input').setInputFiles({
      name: 'corrupt.json',
      mimeType: 'application/json',
      buffer: utf8Buffer('{"tasks": "corrupt-not-array"}'),
    });
    await expect(page.getByTestId('pref-import-error')).toBeVisible();
    await expect(page.getByTestId('pref-import-preview')).toHaveCount(0);

    // Valid JSON backup shows preview counts and restores atomically on confirm
    const restoredPayload = JSON.parse(exportedJsonText) as {
      tasks: Array<Record<string, unknown>>;
    };
    restoredPayload.tasks.push({
      id: makeUuid(999_999),
      title: 'Restored sentinel task',
      notes: '',
      processing: 'inbox',
      parent: null,
      deadline: null,
      effort_minutes: null,
      lifecycle: { status: 'open' },
      logged_at: null,
      trashed_at: null,
      assignee_id: null,
      created_by: makeUuid(999_001),
      updated_by: makeUuid(999_001),
      completed_by: null,
      repeat_occurrence: null,
      source_url: null,
      tag_ids: [],
      created_at: 1_700_000_999_000,
      updated_at: 1_700_000_999_000,
    });

    await page.getByTestId('pref-import-input').setInputFiles({
      name: 'restore-sentinel.json',
      mimeType: 'application/json',
      buffer: utf8Buffer(JSON.stringify(restoredPayload)),
    });
    await expect(page.getByTestId('pref-import-preview')).toBeVisible();
    await expect(page.getByTestId('pref-import-preview-counts')).toContainText(
      `${restoredPayload.tasks.length} tasks`,
    );

    await page.getByTestId('pref-import-confirm').click();
    await expect(page.getByTestId('pref-import-preview')).toHaveCount(0);

    // Close Preferences modal and verify restored task survives page reload
    await page.getByTestId('preferences-close').click();
    await expect(page.getByTestId('preferences-view')).toHaveCount(0);
    await navigateBuiltIn(page, isPhone, 'inbox');
    await expect(page.getByTestId('inbox-view')).toContainText('Restored sentinel task');

    await page.reload();
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
    await navigateBuiltIn(page, isPhone, 'inbox');
    await expect(page.getByTestId('inbox-view')).toContainText('Restored sentinel task');

    expect(errors.consoleErrors).toEqual([]);
    expect(errors.pageErrors).toEqual([]);
  });

  test('1,000-task IndexedDB import, reload persistence, and smooth scroll smoke', async ({
    page,
  }, testInfo) => {
    const isPhone = testInfo.project.name === 'phone';
    const errors = attachErrorCollector(page);

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    const todayIso = await page.evaluate(() => {
      const now = new Date();
      const y = String(now.getFullYear()).padStart(4, '0');
      const m = String(now.getMonth() + 1).padStart(2, '0');
      const d = String(now.getDate()).padStart(2, '0');
      return `${y}-${m}-${d}`;
    });

    await openPreferences(page, isPhone);
    await page.getByTestId('pref-cat-data').click();
    await expect(page.getByTestId('pref-panel-data')).toBeVisible();

    // Read the active IndexedDB user_id so personal plans match the logged-in local actor.
    const currentUserId = await page.evaluate(async () => {
      const req = indexedDB.open('opending_v1', 1);
      const db = await new Promise<IDBDatabase>((resolve, reject) => {
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => reject(req.error);
      });
      const tx = db.transaction(['meta'], 'readonly');
      const getReq = tx.objectStore('meta').get('user_id');
      const rec = await new Promise<{ value?: string } | undefined>((resolve, reject) => {
        getReq.onsuccess = () => resolve(getReq.result as { value?: string } | undefined);
        getReq.onerror = () => reject(getReq.error);
      });
      db.close();
      return rec?.value ?? '00000000-0000-4000-8000-000000000001';
    });

    const payload = build1000TaskBackupJson(todayIso, currentUserId);
    await page.getByTestId('pref-import-input').setInputFiles({
      name: 'stress-1000.json',
      mimeType: 'application/json',
      buffer: utf8Buffer(payload),
    });

    await expect(page.getByTestId('pref-import-preview-counts')).toContainText('1000 tasks');
    await page.getByTestId('pref-import-confirm').click();
    await expect(page.getByTestId('pref-workspace-stats')).toContainText('1000 tasks', {
      timeout: 15_000,
    });

    // Reload browser cold from IndexedDB and verify all 1,000 tasks survived
    await page.reload();
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    await openPreferences(page, isPhone);
    await page.getByTestId('pref-cat-data').click();
    await expect(page.getByTestId('pref-workspace-stats')).toContainText('1000 tasks');
    await page.getByTestId('preferences-close').click();
    await expect(page.getByTestId('preferences-view')).toHaveCount(0);

    // Navigate to Today (120 tasks) and verify scroll works cleanly without overflow or errors
    await navigateBuiltIn(page, isPhone, 'today');
    await expect(page.getByTestId('today-view')).toContainText('Stress Item #1');

    const scrollMetrics = await page.evaluate(() => {
      const zone = document.querySelector<HTMLElement>('.scroll-zone');
      if (!zone) return null;
      const maxScroll = zone.scrollHeight - zone.clientHeight;
      zone.scrollTop = maxScroll;
      const atBottom = zone.scrollTop;
      zone.scrollTop = 0;
      return {
        scrollHeight: zone.scrollHeight,
        clientHeight: zone.clientHeight,
        atBottom,
      };
    });
    expect(scrollMetrics).not.toBeNull();
    expect(scrollMetrics!.scrollHeight).toBeGreaterThan(scrollMetrics!.clientHeight);
    expect(scrollMetrics!.atBottom).toBeGreaterThan(0);

    await assertZeroOverflowAndNoDialogs(page);
    expect(errors.consoleErrors).toEqual([]);
    expect(errors.pageErrors).toEqual([]);
  });

  for (const themeId of THEMES) {
    test(`prefers-reduced-motion: reduce & WCAG AA contrast audit in ${themeId} theme`, async ({
      page,
    }, testInfo) => {
      const isPhone = testInfo.project.name === 'phone';
      const errors = attachErrorCollector(page);

      await page.emulateMedia({ reducedMotion: 'reduce' });
      await page.addInitScript((id: string) => {
        window.localStorage.setItem('opending-theme', id);
      }, themeId);

      await page.goto('/');
      await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
      await assertZeroOverflowAndNoDialogs(page);

      // Verify prefers-reduced-motion disables animations & transitions
      const motionCheck = await page.evaluate(() => {
        const mediaMatches = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
        const buttons = Array.from(document.querySelectorAll<HTMLElement>('button')).slice(0, 6);
        const transitions = buttons.map((b) => getComputedStyle(b).transitionDuration);
        const animations = buttons.map((b) => getComputedStyle(b).animationName);
        return { mediaMatches, transitions, animations };
      });
      expect(motionCheck.mediaMatches).toBe(true);
      for (const dur of motionCheck.transitions) {
        expect(dur).toBe('0s');
      }
      for (const anim of motionCheck.animations) {
        expect(anim).toBe('none');
      }

      // Open Preferences so primary text, muted labels, and primary CTA buttons are all audited
      await openPreferences(page, isPhone);
      await assertZeroOverflowAndNoDialogs(page);

      const auditTargets = async (
        targets: Array<{ label: string; selector: string; minRatio: number }>,
      ) =>
        page.evaluate((entries) => {
          function parseRgba(css: string): [number, number, number, number] {
            const match = css.match(/rgba?\(([^)]+)\)/);
            if (!match) return [0, 0, 0, 0];
            const parts = match[1].split(',').map((s) => Number.parseFloat(s.trim()));
            return [parts[0] ?? 0, parts[1] ?? 0, parts[2] ?? 0, parts[3] ?? 1];
          }

          function composite(
            fg: [number, number, number, number],
            bg: [number, number, number],
          ): [number, number, number] {
            const a = fg[3];
            return [
              fg[0] * a + bg[0] * (1 - a),
              fg[1] * a + bg[1] * (1 - a),
              fg[2] * a + bg[2] * (1 - a),
            ];
          }

          function effectiveBg(el: HTMLElement): [number, number, number] {
            const layers: Array<[number, number, number, number]> = [];
            let cur: HTMLElement | null = el;
            while (cur) {
              const c = parseRgba(getComputedStyle(cur).backgroundColor);
              if (c[3] > 0) layers.push(c);
              cur = cur.parentElement;
            }
            let rgb: [number, number, number] = [255, 255, 255];
            for (let i = layers.length - 1; i >= 0; i -= 1) {
              rgb = composite(layers[i], rgb);
            }
            return rgb;
          }

          function luminance([r, g, b]: [number, number, number]): number {
            const lin = [r, g, b].map((v) => {
              const s = v / 255;
              return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
            });
            return 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2];
          }

          function ratio(fg: [number, number, number], bg: [number, number, number]): number {
            const l1 = luminance(fg);
            const l2 = luminance(bg);
            return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);
          }

          return entries.map((t) => {
            const el = document.querySelector<HTMLElement>(t.selector);
            if (!el) return { ...t, found: false, ratio: 0 };
            const bg = effectiveBg(el);
            const fgRgba = parseRgba(getComputedStyle(el).color);
            const fg = composite(fgRgba, bg);
            return { ...t, found: true, ratio: Number(ratio(fg, bg).toFixed(2)) };
          });
        }, targets);

      const generalContrast = await auditTargets([
        { label: 'Preferences H1', selector: '[data-testid="preferences-view"] h1', minRatio: 3.0 },
        { label: 'Preferences subtitle', selector: '[data-testid="preferences-view"] .pane-sub', minRatio: 4.5 },
        { label: 'Row description', selector: '[data-testid="preferences-view"] .pref-row-desc', minRatio: 4.5 },
        { label: 'Row title', selector: '[data-testid="preferences-view"] .pref-row-title', minRatio: 4.5 },
        { label: 'Theme option label', selector: '[data-testid="pref-theme-paper"] .seg-label', minRatio: 4.5 },
      ]);

      await page.getByTestId('pref-cat-data').click();
      await expect(page.getByTestId('pref-panel-data')).toBeVisible();
      await assertZeroOverflowAndNoDialogs(page);

      const dataContrast = await auditTargets([
        { label: 'Export JSON primary CTA', selector: '[data-testid="pref-export-json"]', minRatio: 4.5 },
        { label: 'Export MD secondary CTA', selector: '[data-testid="pref-export-md"]', minRatio: 4.5 },
      ]);

      const contrastReport = [...generalContrast, ...dataContrast];

      for (const entry of contrastReport) {
        expect(entry.found, `Missing contrast target ${entry.label}`).toBe(true);
        expect(
          entry.ratio,
          `${themeId}: ${entry.label} contrast ${entry.ratio}:1 below ${entry.minRatio}:1`,
        ).toBeGreaterThanOrEqual(entry.minRatio);
      }

      expect(errors.consoleErrors).toEqual([]);
      expect(errors.pageErrors).toEqual([]);
    });
  }
});
