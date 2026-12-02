import { expect, test, type Page } from '@playwright/test';

const THEMES = ['paper', 'graphite'] as const;

async function captureInActiveView(
  page: Page,
  rawTitle: string,
  options?: { when?: 'someday' },
): Promise<void> {
  await page.getByTestId('dock-new-task').click();
  await expect(page.getByTestId('qe-card')).toBeVisible();
  if (options?.when === 'someday') {
    await page.getByTestId('qe-when-pill').click();
    await page.getByTestId('qe-when-someday').click();
  }
  await page.getByTestId('qe-title').fill(rawTitle);
  await page.getByTestId('qe-save').click();
  await expect(page.getByTestId('qe-card')).toBeHidden();
}

for (const themeId of THEMES) {
  test(`v57 project header, spine-aligned live markdown notes, inline checklist peek, and area health cards in ${themeId}`, async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop 1360x880 check only');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => {
      pageErrors.push(err.message);
    });

    await page.addInitScript((t: string) => {
      window.localStorage.setItem('opending-theme', t);
    }, themeId);

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    // 1. Create an Area + an Active Project + a Parked Someday Project inside that Area
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-tab-area').click();
    await page.getByTestId('rc-name').fill('Product');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-area')).toContainText('Product');

    // Attach a direct Area tag
    await page.getByTestId('area-tags-btn').click();
    await expect(page.getByTestId('area-tags-surface')).toBeVisible();
    await page.getByLabel('New area tag').fill('core');
    await page.getByTestId('area-tags-surface').getByRole('button', { name: 'Add' }).click();
    await expect(page.getByTestId('area-tag-core')).toHaveText('#core');
    await page.keyboard.press('Escape');

    // Create a loose Area task
    await captureInActiveView(page, 'Audit quarterly roadmap');
    await expect(page.getByTestId('area-loose-list')).toContainText('Audit quarterly roadmap');

    // Create a second project that will be parked in Someday
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-name').fill('Backlog Ideas');
    await page.getByTestId('rc-area').selectOption({ label: 'Product' });
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-project')).toContainText('Backlog Ideas');
    await page.getByTestId('proj-more-btn').click();
    await expect(page.getByTestId('proj-more-menu')).toBeVisible();
    await page.getByTestId('proj-menu-someday').click();
    await expect(page.getByTestId('proj-plan-pill')).toContainText('Someday');

    // Create primary active project under Product
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-name').fill('Calm Release');
    await page.getByTestId('rc-area').selectOption({ label: 'Product' });
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-project')).toContainText('Calm Release');

    // 2. Add project tasks: 2 active (with effort) + 1 someday (goes into Later)
    await captureInActiveView(page, 'Polish release notes ~30m');
    await expect(page.getByTestId('project-unheaded-list')).toContainText('Polish release notes');

    await captureInActiveView(page, 'Verify installer checksum ~15m');
    await expect(page.getByTestId('project-unheaded-list')).toContainText(
      'Verify installer checksum',
    );

    // Add a Someday task to verify collapsible Later section
    await captureInActiveView(page, 'Post-launch retrospective', { when: 'someday' });

    await expect(page.getByTestId('toggle-later')).toBeVisible();
    await expect(page.getByTestId('project-later-list')).toHaveCount(0);
    await page.getByTestId('toggle-later').click();
    await expect(page.getByTestId('project-later-list')).toContainText('Post-launch retrospective');

    // 3. Verify single-row v57 27px project metadata bar (Plan, Deadline, Tags, Effort sum, •••) without duplicate creation buttons
    await expect(page.getByTestId('proj-add-heading-inline')).toHaveCount(0);
    await expect(page.getByTestId('project-inline-create-btn')).toHaveCount(0);
    await expect(page.getByTestId('proj-effort-sum')).toContainText('45m');
    const metaBarBox = await page.getByTestId('proj-meta-bar').boundingBox();
    expect(metaBarBox).not.toBeNull();
    expect(metaBarBox!.height).toBeGreaterThanOrEqual(25);
    expect(metaBarBox!.height).toBeLessThanOrEqual(30);

    // Check overflow menu items in FloatingSurface (zero modal <dialog>)
    await page.getByTestId('proj-more-btn').click();
    const moreMenu = page.getByTestId('proj-more-menu');
    await expect(moreMenu).toBeVisible();
    await expect(page.getByTestId('proj-menu-add-heading')).toBeVisible();
    await expect(page.getByTestId('proj-menu-someday')).toBeVisible();
    await expect(page.getByTestId('proj-menu-duplicate')).toBeVisible();
    await expect(page.getByTestId('proj-menu-complete')).toBeVisible();
    await expect(page.getByTestId('proj-menu-trash')).toBeVisible();

    // Add an inline section heading via overflow menu (zero <dialog>)
    await page.getByTestId('proj-menu-add-heading').click();
    await expect(page.getByTestId('inline-heading-form')).toBeVisible();
    await page.getByTestId('inline-heading-input').fill('Launch Checklist');
    await page.getByTestId('inline-heading-submit').click();
    const headingBtn = page.locator('[data-testid^="heading-title-"]').first();
    await expect(headingBtn).toHaveText('Launch Checklist');

    // Click-to-rename heading
    await headingBtn.click();
    const renameInput = page.locator('[data-testid^="heading-rename-input-"]').first();
    await renameInput.fill('Ship Gates');
    await renameInput.press('Enter');
    await expect(page.locator('[data-testid^="heading-title-"]').first()).toHaveText('Ship Gates');

    // Archive heading (persisted via WASM/snapshot) and verify it disappears cleanly
    await page.locator('[data-testid^="archive-heading-"]').first().click();
    await expect(page.locator('[data-testid^="project-heading-section-"]')).toHaveCount(0);

    // 4. Live Markdown Notes: XSS-safe rendering + spine alignment (delta <= 1px) + zero Craft toolbar
    const notesInput = page.getByTestId('proj-notes-input');
    await notesInput.click();
    await notesInput.fill(
      'Ship **calm** *notes* with `code`, [Docs](https://opending.dev), <img src=x onerror=alert(1)>, and [bad](javascript:alert(1))',
    );
    await notesInput.blur();

    const notesPreview = page.getByTestId('proj-notes-preview');
    await expect(notesPreview).toBeVisible();
    await expect(notesPreview.locator('strong')).toHaveText('calm');
    await expect(notesPreview.locator('em')).toHaveText('notes');
    await expect(notesPreview.locator('code')).toHaveText('code');
    await expect(notesPreview.locator('a')).toHaveCount(1);
    await expect(notesPreview.locator('a')).toHaveAttribute('href', 'https://opending.dev/');
    await expect(notesPreview.locator('img')).toHaveCount(0);
    await expect(notesPreview.locator('script')).toHaveCount(0);
    await expect(page.locator('[data-rich-cmd]')).toHaveCount(0);

    // Verify spine alignment: project notes left edge aligns flush with project title & task checkbox (delta <= 1px)
    const alignment = await page.evaluate(() => {
      const titleEl = document.querySelector('[data-testid="proj-title"]');
      const notesEl = document.querySelector('[data-testid="proj-notes-preview"]');
      const chkEl = document.querySelector('[data-testid="project-unheaded-list"] button.chk');
      if (!titleEl || !notesEl || !chkEl) return null;
      const tLeft = titleEl.getBoundingClientRect().left;
      const nLeft = notesEl.getBoundingClientRect().left;
      const cLeft = chkEl.getBoundingClientRect().left;
      return {
        deltaTitle: Math.abs(nLeft - tLeft),
        deltaCheckbox: Math.abs(nLeft - cLeft),
      };
    });
    expect(alignment).not.toBeNull();
    expect(alignment!.deltaTitle).toBeLessThanOrEqual(1);
    expect(alignment!.deltaCheckbox).toBeLessThanOrEqual(1);

    // 5. ChecklistEditor inside TaskEditorCard + InlineChecklistPeek directly beneath collapsed TaskRow
    const firstTaskRow = page
      .getByTestId('project-unheaded-list')
      .getByTestId('engine-task-row')
      .first();
    const taskId = await firstTaskRow.getAttribute('data-task-id');
    expect(taskId).toBeTruthy();

    // Open TaskEditorCard to add initial checklist steps via ChecklistEditor
    await firstTaskRow.dblclick();
    const editorCard = page.getByTestId('task-editor-card');
    await expect(editorCard).toBeVisible();
    await expect(page.getByTestId(`checklist-editor-${taskId}`)).toBeVisible();

    const editorAddInput = page.getByTestId('checklist-add-input');
    await editorAddInput.fill('Draft changelog');
    await editorAddInput.press('Enter');
    await editorAddInput.fill('Tag v1.0 release');
    await editorAddInput.press('Enter');
    await expect(page.getByTestId('checklist-progress-count')).toContainText('0/2');

    // Close TaskEditorCard so the row collapses with its ☑ 0/2 badge
    await page.keyboard.press('Escape');
    await expect(editorCard).toBeHidden();

    const badge = page.getByTestId(`inline-chk-btn-${taskId}`);
    await expect(badge).toContainText('0/2');

    // Click ☑ badge to expand InlineChecklistPeek directly beneath the collapsed row (without opening editor)
    await badge.click();
    await expect(page.getByTestId('task-editor-card')).toHaveCount(0);
    await expect(page.getByTestId(`inline-chk-peek-${taskId}`)).toBeVisible();

    // Toggle first step inline -> badge updates to 1/2
    const firstStepCheckbox = page
      .getByTestId(`inline-chk-peek-${taskId}`)
      .locator('input[type="checkbox"]')
      .first();
    await firstStepCheckbox.click();
    await expect(badge).toContainText('1/2');

    // Add a 3rd step inline via `+ Add step inline ↵` -> stays at end & updates badge to 1/3
    const inlineAdd = page.getByTestId(`inline-chk-add-${taskId}`);
    await inlineAdd.fill('Publish release notes');
    await inlineAdd.press('Enter');
    await expect(badge).toContainText('1/3');
    const stepTexts = await page
      .getByTestId(`inline-chk-peek-${taskId}`)
      .locator('.inline-chk-text')
      .allTextContents();
    expect(stepTexts).toEqual(['Draft changelog', 'Tag v1.0 release', 'Publish release notes']);

    // Collapse & re-expand peek via badge click
    await badge.click();
    await expect(page.getByTestId(`inline-chk-peek-${taskId}`)).toHaveCount(0);
    await badge.click();
    await expect(page.getByTestId(`inline-chk-peek-${taskId}`)).toBeVisible();

    // Verify InlineChecklistPeek open/toggle/add across another view (Anytime)
    const projectId = await page.getByTestId('special-view-project').getAttribute('data-project-id');
    expect(projectId).toBeTruthy();

    await page.getByTestId('nav-anytime').click();
    await expect(page.getByTestId('anytime-view')).toBeVisible();
    const anytimeBadge = page.getByTestId(`inline-chk-btn-${taskId}`);
    await expect(anytimeBadge).toContainText('1/3');
    await anytimeBadge.click();
    await expect(page.getByTestId('task-editor-card')).toHaveCount(0);
    await expect(page.getByTestId(`inline-chk-peek-${taskId}`)).toBeVisible();

    await page
      .getByTestId(`inline-chk-peek-${taskId}`)
      .locator('input[type="checkbox"]')
      .nth(1)
      .click();
    await expect(anytimeBadge).toContainText('2/3');

    const anytimeInlineAdd = page.getByTestId(`inline-chk-add-${taskId}`);
    await anytimeInlineAdd.fill('Verify telemetry');
    await anytimeInlineAdd.press('Enter');
    await expect(anytimeBadge).toContainText('2/4');
    const crossViewSteps = await page
      .getByTestId(`inline-chk-peek-${taskId}`)
      .locator('.inline-chk-text')
      .allTextContents();
    expect(crossViewSteps).toEqual([
      'Draft changelog',
      'Tag v1.0 release',
      'Publish release notes',
      'Verify telemetry',
    ]);

    // Return to Calm Release project and confirm cross-view checklist state persisted
    await page.getByTestId(`nav-project-${projectId}`).click();
    await expect(page.getByTestId('special-view-project')).toContainText('Calm Release');
    await expect(page.getByTestId(`inline-chk-btn-${taskId}`)).toContainText('2/4');

    // Complete 1 task in Calm Release so progress is 1/3 (33%)
    const returnTaskRow = page
      .getByTestId('project-unheaded-list')
      .getByTestId('engine-task-row')
      .first();
    await returnTaskRow.locator('button.chk').click();

    // 6. Navigate back to Area view and verify Project Health Cards (ProgressPie + ↳ Next: + %) + Someday card
    await page.getByTestId('proj-area-crumb').click();
    await expect(page.getByTestId('special-view-area')).toContainText('Product');

    const activeGrid = page.getByTestId('area-projects-grid');
    await expect(activeGrid).toContainText('Calm Release');
    await expect(activeGrid).toContainText('1/3 · 33%');
    await expect(activeGrid).toContainText('↳ Next:');
    await expect(activeGrid).toContainText('Verify installer checksum');
    await expect(activeGrid.locator('svg.progress-pie').first()).toBeVisible();

    const somedayGrid = page.getByTestId('area-someday-projects-grid');
    await expect(somedayGrid).toContainText('Backlog Ideas');
    await expect(somedayGrid).toContainText('Someday');

    // 7. Reopen project from Area health card and verify completion cascade + Undo toast in WASM
    await page.getByTestId(`proj-card-${projectId}`).click();
    await expect(page.getByTestId('special-view-project')).toContainText('Calm Release');
    await page.getByTestId('proj-more-btn').click();
    await page.getByTestId('proj-menu-complete').click();
    await expect(page.getByTestId('proj-complete-confirm')).toContainText('2 open tasks');
    await page.getByTestId('proj-complete-confirm-btn').click();
    await expect(page.getByTestId('proj-completed-banner')).toBeVisible();
    await expect(page.getByTestId('proj-effort-sum')).toContainText('0m');

    const undoBtn = page.getByTestId('toast').getByRole('button', { name: 'Undo' });
    await expect(undoBtn).toBeVisible();
    await undoBtn.click();
    await expect(page.getByTestId('proj-completed-banner')).toHaveCount(0);
    await expect(page.getByTestId('proj-effort-sum')).toContainText('15m');

    // Zero overflow & zero <dialog> & zero errors
    const layoutMetrics = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
      dialogCount: document.querySelectorAll('dialog').length,
    }));
    expect(layoutMetrics.scrollWidth).toBeLessThanOrEqual(layoutMetrics.innerWidth);
    expect(layoutMetrics.dialogCount).toBe(0);
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test(`archived project headings contain tasks, disclose under Archived headings (N), restore via Undo toast, Cmd/Ctrl+Z, and Unarchive in ${themeId}`, async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop 1360x880 check only');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => {
      pageErrors.push(err.message);
    });

    await page.addInitScript((t: string) => {
      window.localStorage.setItem('opending-theme', t);
    }, themeId);

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    // 1. Create project, heading, unheaded task, and two open tasks under that heading
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-name').fill('Heading Archive Lab');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-project')).toContainText('Heading Archive Lab');
    const projectId = await page.getByTestId('special-view-project').getAttribute('data-project-id');
    expect(projectId).toBeTruthy();

    await captureInActiveView(page, 'Stay unheaded task');
    await captureInActiveView(page, 'Archive candidate alpha');
    await captureInActiveView(page, 'Archive candidate beta');
    await expect(page.getByTestId('project-unheaded-list')).toContainText('Archive candidate beta');

    await page.getByTestId('proj-more-btn').click();
    await page.getByTestId('proj-menu-add-heading').click();
    await page.getByTestId('inline-heading-input').fill('Phase 1');
    await page.getByTestId('inline-heading-submit').click();

    const headingSection = page.locator('[data-testid^="project-heading-section-"]').first();
    const headingId = await headingSection.getAttribute('data-heading-id');
    expect(headingId).toBeTruthy();

    // Move two tasks into Phase 1 heading via heading dropzone & heading row
    await page
      .getByTestId('project-unheaded-list')
      .getByTestId('engine-task-row')
      .filter({ hasText: 'Archive candidate alpha' })
      .dragTo(headingSection.locator('[data-heading-dropzone]'));
    await expect(headingSection).toContainText('Archive candidate alpha');

    await page
      .getByTestId('project-unheaded-list')
      .getByTestId('engine-task-row')
      .filter({ hasText: 'Archive candidate beta' })
      .dragTo(
        headingSection
          .getByTestId('engine-task-row')
          .filter({ hasText: 'Archive candidate alpha' }),
      );
    await expect(headingSection.getByTestId('engine-task-row')).toHaveCount(2);
    await expect(page.getByTestId('project-unheaded-list').getByTestId('engine-task-row')).toHaveCount(1);

    // 2. Archive Phase 1 -> heading + both tasks hidden from active/unheaded lists, Undo toast appears, disclosure appears
    await page.getByTestId(`archive-heading-${headingId}`).click();
    await expect(page.locator('[data-testid^="project-heading-section-"]')).toHaveCount(0);
    await expect(page.getByTestId('project-unheaded-list')).toContainText('Stay unheaded task');
    await expect(page.getByTestId('project-unheaded-list')).not.toContainText('Archive candidate alpha');
    await expect(page.getByTestId('project-unheaded-list')).not.toContainText('Archive candidate beta');
    await expect(page.getByTestId('project-unheaded-list').getByTestId('engine-task-row')).toHaveCount(1);

    const toastUndoBtn = page.getByTestId('toast').getByRole('button', { name: 'Undo' });
    await expect(page.getByTestId('toast')).toContainText('Archived heading "Phase 1"');
    await expect(toastUndoBtn).toBeVisible();

    const archivedToggle = page.getByTestId('toggle-archived-headings');
    await expect(archivedToggle).toBeVisible();
    await expect(archivedToggle).toContainText('Archived headings (1)');
    await expect(page.getByTestId('project-archived-headings-list')).toHaveCount(0);

    // 3. Click Undo in toast -> atomically restores heading AND both tasks
    await toastUndoBtn.click();
    await expect(page.getByTestId(`project-heading-section-${headingId}`)).toBeVisible();
    await expect(page.getByTestId(`project-heading-section-${headingId}`)).toContainText('Archive candidate alpha');
    await expect(page.getByTestId(`project-heading-section-${headingId}`)).toContainText('Archive candidate beta');
    await expect(page.getByTestId('project-archived-headings-section')).toHaveCount(0);

    // 4. Archive again, inspect expanded Archived headings (1), then Undo via Cmd/Ctrl+Z
    await page.getByTestId(`archive-heading-${headingId}`).click();
    await expect(page.locator('[data-testid^="project-heading-section-"]')).toHaveCount(0);
    await page.getByTestId('toggle-archived-headings').click();
    await expect(page.getByTestId(`archived-heading-title-${headingId}`)).toHaveText('Phase 1');
    await expect(page.getByTestId(`archived-heading-count-${headingId}`)).toHaveText('2 tasks');
    await expect(page.getByTestId(`archived-heading-tasks-${headingId}`)).toContainText('Archive candidate alpha');
    await expect(page.getByTestId(`archived-heading-tasks-${headingId}`)).toContainText('Archive candidate beta');

    await page.keyboard.press('ControlOrMeta+z');
    await expect(page.getByTestId(`project-heading-section-${headingId}`)).toBeVisible();
    await expect(page.getByTestId(`project-heading-section-${headingId}`)).toContainText('Archive candidate alpha');
    await expect(page.getByTestId(`project-heading-section-${headingId}`)).toContainText('Archive candidate beta');
    await expect(page.getByTestId('project-archived-headings-section')).toHaveCount(0);

    // 5. Archive a third time, verify cross-view hiding in Anytime, then restore via explicit Unarchive button
    await page.getByTestId(`archive-heading-${headingId}`).click();
    await expect(page.locator('[data-testid^="project-heading-section-"]')).toHaveCount(0);

    await page.getByTestId('nav-anytime').click();
    await expect(page.getByTestId('anytime-view')).toContainText('Stay unheaded task');
    await expect(page.getByTestId('anytime-view')).not.toContainText('Archive candidate alpha');
    await expect(page.getByTestId('anytime-view')).not.toContainText('Archive candidate beta');

    await page.getByTestId(`nav-project-${projectId}`).click();
    await expect(page.getByTestId('toggle-archived-headings')).toContainText('Archived headings (1)');
    await page.getByTestId('toggle-archived-headings').click();
    await page.getByTestId(`unarchive-heading-${headingId}`).click();

    await expect(page.getByTestId(`project-heading-section-${headingId}`)).toBeVisible();
    await expect(page.getByTestId(`project-heading-section-${headingId}`)).toContainText('Archive candidate alpha');
    await expect(page.getByTestId(`project-heading-section-${headingId}`)).toContainText('Archive candidate beta');
    await expect(page.getByTestId('project-archived-headings-section')).toHaveCount(0);

    const layoutMetrics = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
      dialogCount: document.querySelectorAll('dialog').length,
    }));
    expect(layoutMetrics.scrollWidth).toBeLessThanOrEqual(layoutMetrics.innerWidth);
    expect(layoutMetrics.dialogCount).toBe(0);
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test(`archived heading Trash UI: empty immediate + Undo, non-empty Keep tasks vs Trash all inline choices, TrashView Restore & Empty Trash in ${themeId}`, async ({
    page,
  }, testInfo) => {
    const isPhone = testInfo.project.name === 'phone';
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => {
      pageErrors.push(err.message);
    });

    await page.addInitScript((t: string) => {
      window.localStorage.setItem('opending-theme', t);
    }, themeId);

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    // Helper: create a heading in the current project
    const createHeading = async (title: string): Promise<string> => {
      if (isPhone) {
        await page.getByTestId('mob-more-btn').click();
        await page.getByTestId('mopt-proj-heading').click();
      } else {
        await page.getByTestId('proj-more-btn').click();
        await page.getByTestId('proj-menu-add-heading').click();
      }
      await expect(page.getByTestId('inline-heading-form')).toBeVisible();
      await page.getByTestId('inline-heading-input').fill(title);
      await page.getByTestId('inline-heading-submit').click();
      const section = page
        .locator('[data-testid^="project-heading-section-"]')
        .filter({ hasText: title })
        .first();
      await expect(section).toBeVisible();
      const id = await section.getAttribute('data-heading-id');
      expect(id).toBeTruthy();
      return id!;
    };

    const createProjectTask = async (title: string): Promise<void> => {
      if (isPhone) {
        await page.getByTestId('mtab-add').click();
        await expect(page.getByTestId('mob-quick-entry-input')).toBeVisible();
        await page.getByTestId('mob-quick-entry-input').fill(title);
        await page.getByTestId('mob-quick-entry-submit').click();
      } else {
        await captureInActiveView(page, title);
      }
      await expect(page.getByTestId('project-unheaded-list')).toContainText(title);
    };

    const moveUnheadedTaskToHeading = async (taskTitle: string, headingId: string): Promise<void> => {
      if (isPhone) {
        const row = page
          .getByTestId('project-unheaded-list')
          .getByTestId('mobile-edit-task')
          .filter({ hasText: taskTitle })
          .first();
        await row.click();
        await row.click();
        await expect(page.getByTestId('inline-task-editor')).toBeVisible();
        await page.getByTestId('mob-pill-move').click();
        await page.getByTestId(`move-opt-heading-${headingId}`).click();
        await page.getByTestId('inline-task-editor-done').click();
      } else {
        await page
          .getByTestId('project-unheaded-list')
          .getByTestId('engine-task-row')
          .filter({ hasText: taskTitle })
          .dragTo(page.getByTestId(`project-heading-section-${headingId}`).locator('[data-heading-dropzone]'));
      }
      await expect(page.getByTestId(`project-heading-section-${headingId}`)).toContainText(taskTitle);
    };

    const openTrash = async (): Promise<void> => {
      if (isPhone) {
        await page.getByTestId('mobile-menu').click();
        await page.getByTestId('drawer-nav-trash').click();
      } else {
        await page.getByTestId('nav-trash').click();
      }
      await expect(page.getByTestId('trash-view')).toBeVisible();
    };

    const openProjectById = async (projectId: string): Promise<void> => {
      if (isPhone) {
        await page.getByTestId('mobile-menu').click();
        await page.getByTestId(`drawer-project-${projectId}`).click();
      } else {
        await page.getByTestId(`nav-project-${projectId}`).click();
      }
      await expect(page.getByTestId('special-view-project')).toBeVisible();
    };

    // 1. Create a fresh project
    if (isPhone) {
      await page.getByTestId('mobile-menu').click();
      await page.getByTestId('drawer-new-list-trigger').click();
    } else {
      await page.getByTestId('new-list-trigger').click();
    }
    await page.getByTestId('rc-name').fill('Trash Heading Lab');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-project')).toContainText('Trash Heading Lab');
    const projectId = await page.getByTestId('special-view-project').getAttribute('data-project-id');
    expect(projectId).toBeTruthy();

    // 2. Empty archived heading -> immediate trash + atomic Undo toast
    const emptyHeadingId = await createHeading('Empty Phase');
    await page.getByTestId(`archive-heading-${emptyHeadingId}`).click();
    await expect(page.getByTestId('toggle-archived-headings')).toContainText('Archived headings (1)');
    await page.getByTestId('toggle-archived-headings').click();

    const emptyUnarchiveBtn = page.getByTestId(`unarchive-heading-${emptyHeadingId}`);
    const emptyTrashBtn = page.getByTestId(`trash-heading-${emptyHeadingId}`);
    await expect(emptyUnarchiveBtn).toBeVisible();
    await expect(emptyTrashBtn).toBeVisible();
    await expect(emptyUnarchiveBtn).toHaveText('');
    await expect(emptyTrashBtn).toHaveText('');

    if (isPhone) {
      const trashBox = await emptyTrashBtn.boundingBox();
      expect(trashBox).not.toBeNull();
      expect(trashBox!.height).toBeGreaterThanOrEqual(32);
    }

    await emptyTrashBtn.click();
    await expect(page.getByTestId('project-archived-headings-section')).toHaveCount(0);
    await expect(page.getByTestId('toast')).toContainText('Moved heading "Empty Phase" to Trash');
    await page.getByTestId('toast').getByRole('button', { name: 'Undo' }).click();
    await expect(page.getByTestId('toggle-archived-headings')).toContainText('Archived headings (1)');

    // Trash empty heading again so we verify TrashView handles heading-only trash + Empty Trash
    await page.getByTestId(`trash-heading-${emptyHeadingId}`).click();
    await expect(page.getByTestId('project-archived-headings-section')).toHaveCount(0);

    if (!isPhone) {
      await expect(page.getByTestId('nav-count-trash')).toHaveText('1');
    }
    await openTrash();
    await expect(page.getByTestId(`trashed-heading-${emptyHeadingId}`)).toBeVisible();
    await expect(page.getByTestId(`trashed-heading-project-${emptyHeadingId}`)).toHaveText('Trash Heading Lab');
    await expect(page.getByTestId('empty-trash-trigger')).toContainText('Empty Trash (1)');
    await page.getByTestId('empty-trash-trigger').click();
    await page.getByTestId('confirm-empty-trash').click();
    await expect(page.getByTestId('trash-empty')).toBeVisible();

    // 3. Non-empty archived heading -> inline 3 choices: Cancel / Escape, Keep tasks + Undo, Trash all -> TrashView Restore -> Empty Trash
    await openProjectById(projectId!);
    const busyHeadingId = await createHeading('Active Sprint');
    await createProjectTask('Ship heading trash');
    await moveUnheadedTaskToHeading('Ship heading trash', busyHeadingId);

    await page.getByTestId(`archive-heading-${busyHeadingId}`).click();
    await expect(page.getByTestId('toggle-archived-headings')).toContainText('Archived headings (1)');
    await page.getByTestId('toggle-archived-headings').click();

    await page.getByTestId(`trash-heading-${busyHeadingId}`).click();
    const choices = page.getByTestId(`trash-heading-choices-${busyHeadingId}`);
    await expect(choices).toBeVisible();
    await expect(page.getByTestId(`trash-heading-keep-${busyHeadingId}`)).toBeVisible();
    await expect(page.getByTestId(`trash-heading-all-${busyHeadingId}`)).toBeVisible();
    await expect(page.getByTestId(`trash-heading-cancel-${busyHeadingId}`)).toBeVisible();

    if (isPhone) {
      const keepBox = await page.getByTestId(`trash-heading-keep-${busyHeadingId}`).boundingBox();
      expect(keepBox).not.toBeNull();
      expect(keepBox!.height).toBeGreaterThanOrEqual(32);
      const mobileOverflow = await page.evaluate(
        () => document.documentElement.scrollWidth <= window.innerWidth,
      );
      expect(mobileOverflow).toBe(true);
    }

    // Dismiss via Escape
    await page.keyboard.press('Escape');
    await expect(choices).toHaveCount(0);

    // Keep tasks -> detaches open task to project root; Undo restores heading + reattaches task
    await page.getByTestId(`trash-heading-${busyHeadingId}`).click();
    await page.getByTestId(`trash-heading-keep-${busyHeadingId}`).click();
    await expect(page.getByTestId('project-archived-headings-section')).toHaveCount(0);
    await expect(page.getByTestId('project-unheaded-list')).toContainText('Ship heading trash');

    await page.getByTestId('toast').getByRole('button', { name: 'Undo' }).click();
    await expect(page.getByTestId('toggle-archived-headings')).toContainText('Archived headings (1)');
    await expect(page.getByTestId('project-unheaded-list')).toHaveCount(0);

    // Trash all -> trashes heading + linked open task -> Restore from TrashView cascades both back
    await page.getByTestId(`trash-heading-${busyHeadingId}`).click();
    await page.getByTestId(`trash-heading-all-${busyHeadingId}`).click();
    await expect(page.getByTestId('project-archived-headings-section')).toHaveCount(0);
    await expect(page.getByTestId('project-unheaded-list')).toHaveCount(0);

    await openTrash();
    await expect(page.getByTestId(`trashed-heading-${busyHeadingId}`)).toBeVisible();
    await expect(page.getByTestId('trash-task-list')).toContainText('Ship heading trash');
    await expect(page.getByTestId('empty-trash-trigger')).toContainText('Empty Trash (2)');

    await page.getByTestId(`restore-heading-${busyHeadingId}`).click();
    await expect(page.getByTestId('trash-empty')).toBeVisible();

    await openProjectById(projectId!);
    await expect(page.getByTestId('toggle-archived-headings')).toContainText('Archived headings (1)');
    await page.getByTestId('toggle-archived-headings').click();
    await expect(page.getByTestId(`archived-heading-tasks-${busyHeadingId}`)).toContainText('Ship heading trash');

    // Final Trash all + Empty Trash purge verification
    await page.getByTestId(`trash-heading-${busyHeadingId}`).click();
    await page.getByTestId(`trash-heading-all-${busyHeadingId}`).click();
    await openTrash();
    await expect(page.getByTestId('empty-trash-trigger')).toContainText('Empty Trash (2)');
    await page.getByTestId('empty-trash-trigger').click();
    await page.getByTestId('confirm-empty-trash').click();
    await expect(page.getByTestId('trash-empty')).toBeVisible();

    const layoutMetrics = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
      dialogCount: document.querySelectorAll('dialog').length,
    }));
    expect(layoutMetrics.scrollWidth).toBeLessThanOrEqual(layoutMetrics.innerWidth);
    expect(layoutMetrics.dialogCount).toBe(0);
    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
}
