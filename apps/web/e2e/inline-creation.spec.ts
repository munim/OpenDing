import { expect, test, type Locator, type Page } from '@playwright/test';

const THEMES = ['paper', 'graphite'] as const;

async function getModKey(page: Page): Promise<'Meta' | 'Control'> {
  const isMac = await page.evaluate(() =>
    /mac|iphone|ipad|ipod/i.test(navigator.platform || navigator.userAgent || ''),
  );
  return isMac ? 'Meta' : 'Control';
}

async function createConsecutiveInlineTasks(
  page: Page,
  input: Locator,
  list: Locator,
  titles: readonly string[],
): Promise<void> {
  await expect(input).toBeVisible();
  await expect(input).toBeFocused();
  for (const title of titles) {
    // Type directly into the already-focused input without re-clicking
    await page.keyboard.type(title);
    await expect(input).toHaveValue(title);
    await page.keyboard.press('Enter');
    await expect(list).toContainText(title);
    await expect(input).toHaveValue('');
    await expect(input).toBeFocused();
    await expect(page.getByTestId('command-palette')).toBeHidden();
  }
}

async function createConsecutiveQuickEntryTasks(
  page: Page,
  modKey: 'Meta' | 'Control',
  list: Locator,
  titles: readonly string[],
): Promise<void> {
  const card = page.getByTestId('qe-card');
  const titleInput = page.getByTestId('qe-title');
  await expect(card).toBeVisible();
  await expect(titleInput).toBeFocused();
  for (let i = 0; i < titles.length; i += 1) {
    const title = titles[i]!;
    await titleInput.fill(title);
    if (i < titles.length - 1) {
      await titleInput.press(`${modKey}+Enter`);
      await expect(list).toContainText(title);
      await expect(titleInput).toHaveValue('');
      await expect(titleInput).toBeFocused();
      await expect(card).toBeVisible();
    } else {
      await titleInput.press('Enter');
      await expect(card).toBeHidden();
      await expect(list).toContainText(title);
    }
  }
}

for (const themeId of THEMES) {
  test(`unified context-aware Quick Entry across views + heading pre-fill + This Evening inline creation in ${themeId}`, async ({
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

    await page.addInitScript((id: string) => {
      window.localStorage.setItem('opending-theme', id);
    }, themeId);

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
    await expect(page.locator('html')).toHaveAttribute('data-theme', themeId);
    const modKey = await getModKey(page);

    // 1. Today (daytime): inline trigger removed; BatchDock New opens Quick Entry pre-filled for Today
    await expect(page.getByTestId('today-view')).toBeVisible();
    await expect(page.getByTestId('today-inline-create-btn')).toHaveCount(0);
    await expect(page.getByTestId('quick-entry-trigger')).toHaveCount(0);
    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-when-pill')).toContainText('Today');
    await createConsecutiveQuickEntryTasks(page, modKey, page.getByTestId('today-flat-list'), [
      'Alpha focus',
      'Beta focus',
      'Gamma focus',
    ]);
    await expect(page.getByTestId('nav-count-today')).toHaveText('3');

    // Mod+N opens context-aware Quick Entry on desktop web
    await page.keyboard.press(`${modKey}+n`);
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await expect(page.getByTestId('qe-when-pill')).toContainText('Today');
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('qe-card')).toBeHidden();

    // 2. This Evening consecutive inline creation remains intact
    const eveningInput = page.getByTestId('evening-inline-input');
    await eveningInput.click();
    await createConsecutiveInlineTasks(
      page,
      eveningInput,
      page.getByTestId('evening-task-list'),
      ['Evening one', 'Evening two'],
    );
    await expect(page.getByTestId('nav-count-today')).toHaveText('5');
    await page.keyboard.press('Escape');
    await expect(eveningInput).not.toBeFocused();

    // 3. Inbox: inline trigger removed; BatchDock New opens Quick Entry pre-filled for Inbox
    await page.getByTestId('nav-inbox').click();
    await expect(page.getByTestId('inbox-view')).toBeVisible();
    await expect(page.getByTestId('inbox-inline-create-btn')).toHaveCount(0);

    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Inbox');
    await createConsecutiveQuickEntryTasks(page, modKey, page.getByTestId('inbox-task-list'), [
      'Inbox one',
      'Inbox two',
    ]);
    await expect(page.getByTestId('nav-count-inbox')).toHaveText('2');

    // 4. Anytime: inline trigger removed; BatchDock New opens Quick Entry pre-filled for Anytime
    await page.getByTestId('nav-anytime').click();
    await expect(page.getByTestId('anytime-view')).toBeVisible();
    await expect(page.getByTestId('anytime-inline-create-btn')).toHaveCount(0);

    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-when-pill')).toContainText('Anytime');
    await createConsecutiveQuickEntryTasks(page, modKey, page.getByTestId('anytime-loose-list'), [
      'Backlog one',
      'Backlog two',
    ]);

    // 5. Project: no dock-new-heading; BatchDock New pre-fills project & selected heading context
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-name').fill('Inline Roadmap');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-project')).toContainText('Inline Roadmap');
    await expect(page.getByTestId('dock-new-heading')).toHaveCount(0);

    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Inline Roadmap');
    await createConsecutiveQuickEntryTasks(
      page,
      modKey,
      page.getByTestId('project-unheaded-list'),
      ['Project root A', 'Project root B'],
    );

    // Add a heading via project overflow menu, create first heading task via Quick Entry dest picker
    await page.getByTestId('proj-more-btn').click();
    await expect(page.getByTestId('proj-more-menu')).toBeVisible();
    await page.getByTestId('proj-menu-add-heading').click();
    await page.getByTestId('inline-heading-input').fill('Phase One');
    await page.getByTestId('inline-heading-submit').click();

    const headingSection = page
      .locator('[data-testid^="project-heading-section-"]')
      .filter({ hasText: 'Phase One' })
      .first();
    await expect(headingSection).toBeVisible();
    const headingId = await headingSection.getAttribute('data-heading-id');
    expect(headingId).toBeTruthy();

    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await page.getByTestId('qe-dest-pill').click();
    await page.locator(`[data-testid^="qe-dest-opt-head:"][data-testid$=":${headingId}"]`).click();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Phase One');
    await page.getByTestId('qe-title').fill('Heading task 1');
    await page.getByTestId('qe-title').press('Enter');
    await expect(page.getByTestId('qe-card')).toBeHidden();
    await expect(headingSection).toContainText('Heading task 1');
    await expect(page.getByTestId('project-unheaded-list')).not.toContainText('Heading task 1');

    // Selecting a task under a heading pre-fills { projectId, headingId } on next Quick Entry open
    const headingTaskRow = headingSection
      .getByTestId('engine-task-row')
      .filter({ hasText: 'Heading task 1' });
    await headingTaskRow.click();
    await expect(headingTaskRow).toHaveAttribute('data-selected', 'true');
    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Inline Roadmap › Phase One');
    await page.getByTestId('qe-title').fill('Heading task 2');
    await page.getByTestId('qe-title').press('Enter');
    await expect(page.getByTestId('qe-card')).toBeHidden();
    await expect(headingSection).toContainText('Heading task 2');

    // Space on a focused heading row opens Quick Entry with that heading context
    await headingTaskRow.focus();
    await expect(headingTaskRow).toBeFocused();
    await page.keyboard.press('Space');
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Inline Roadmap › Phase One');
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('qe-card')).toBeHidden();

    // Space on a focused unheaded project row uses project root (not stale heading selection)
    const rootTaskRow = page
      .getByTestId('project-unheaded-list')
      .getByTestId('engine-task-row')
      .filter({ hasText: 'Project root A' });
    await rootTaskRow.focus();
    await expect(rootTaskRow).toBeFocused();
    await page.keyboard.press('Space');
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Inline Roadmap');
    await expect(page.getByTestId('qe-dest-pill')).not.toContainText('Phase One');
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('qe-card')).toBeHidden();

    // 6. Area: inline trigger removed; BatchDock New opens Quick Entry pre-filled for Area
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-tab-area').click();
    await page.getByTestId('rc-name').fill('Operations');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-area')).toContainText('Operations');
    await expect(page.getByTestId('area-inline-create-btn')).toHaveCount(0);

    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-dest-pill')).toContainText('Operations');
    await createConsecutiveQuickEntryTasks(page, modKey, page.getByTestId('area-loose-list'), [
      'Area task 1',
      'Area task 2',
    ]);

    // 7. Floating QuickEntry keeps Cmd/Ctrl+Enter (save & stay open) and Enter (save & close)
    await page.addInitScript(() => {
      (window as unknown as { __qeClosedCount?: number }).__qeClosedCount = 0;
      window.addEventListener('opending:quick-entry-close', () => {
        const w = window as unknown as { __qeClosedCount?: number };
        w.__qeClosedCount = (w.__qeClosedCount ?? 0) + 1;
      });
    });
    await page.goto('/quick-entry');
    await expect(page.getByTestId('qe-card')).toBeVisible();
    const qeTitle = page.getByTestId('qe-title');
    await expect(qeTitle).toBeFocused();

    await qeTitle.fill('Quick entry next task');
    await qeTitle.press(`${modKey}+Enter`);
    await expect(page.getByTestId('qe-session-chip')).toHaveText('✓ 1 captured');
    await expect(qeTitle).toHaveValue('');
    await expect(qeTitle).toBeFocused();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    const closedAfterModEnter = await page.evaluate(
      () => (window as unknown as { __qeClosedCount?: number }).__qeClosedCount ?? 0,
    );
    expect(closedAfterModEnter).toBe(0);

    await qeTitle.fill('Quick entry final task');
    await qeTitle.press('Enter');
    await expect
      .poll(() =>
        page.evaluate(
          () => (window as unknown as { __qeClosedCount?: number }).__qeClosedCount ?? 0,
        ),
      )
      .toBe(1);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
}
