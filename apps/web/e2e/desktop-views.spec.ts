import { expect, test, type Page } from '@playwright/test';

const THEMES = [
  { id: 'paper', expectedPaper: '#fbfbfc' },
  { id: 'graphite', expectedPaper: '#181a1e' },
] as const;

const PRUNED_V62_PATTERNS = [
  /focus timer/i,
  /review ritual/i,
  /project templates/i,
  /saved perspectives/i,
  /\bv6[0-9]\b/i,
  /\bdebug\b/i,
];

async function assertZeroOverflowAndNoDialogs(page: Page): Promise<void> {
  const metrics = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
    dialogCount: document.querySelectorAll('dialog').length,
  }));
  expect(metrics.scrollWidth).toBeLessThanOrEqual(metrics.innerWidth);
  expect(metrics.dialogCount).toBe(0);
}

for (const themeCase of THEMES) {
  test(`desktop 1360x880 navigation, inline + New List, Focus Mode, and v62 cutline in ${themeCase.id}`, async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop 1360x880 check only');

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

    await page.addInitScript((themeId: string) => {
      window.localStorage.setItem('opending-theme', themeId);
    }, themeCase.id);

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

    const viewport = page.viewportSize();
    expect(viewport).toEqual({ width: 1360, height: 880 });

    const activeTheme = await page.evaluate(() => ({
      theme: document.documentElement.dataset.theme,
      paper: getComputedStyle(document.documentElement).getPropertyValue('--paper').trim(),
    }));
    expect(activeTheme.theme).toBe(themeCase.id);
    expect(activeTheme.paper.toLowerCase()).toBe(themeCase.expectedPaper);

    // Clean calm header density & pruned v62 cutline
    const headerBox = await page.locator('header.canvas-top').boundingBox();
    expect(headerBox).not.toBeNull();
    expect(headerBox!.height).toBeLessThanOrEqual(60);

    const visibleHeaderButtons = await page
      .locator('header.canvas-top button')
      .evaluateAll((buttons) =>
        buttons
          .filter((btn) => getComputedStyle(btn).display !== 'none')
          .map((btn) => btn.textContent?.trim() ?? ''),
      );
    expect(visibleHeaderButtons).toEqual(['Focus', 'Quick Entry']);

    const bodyText = await page.locator('body').innerText();
    for (const pattern of PRUNED_V62_PATTERNS) {
      expect(bodyText).not.toMatch(pattern);
    }

    // 1. Today + This Evening inline add + Flat/Grouped toggle
    await expect(page.getByTestId('today-view')).toBeVisible();
    await expect(page.getByTestId('today-status-strip')).toBeVisible();
    await expect(page.getByTestId('this-evening-section')).toBeVisible();
    await assertZeroOverflowAndNoDialogs(page);

    const eveningInput = page.getByTestId('evening-inline-input');
    await eveningInput.fill('Evening calm review');
    await eveningInput.press('Enter');
    await expect(page.getByTestId('evening-task-list')).toContainText('Evening calm review');
    await expect(page.getByTestId('nav-count-today')).toHaveText('1');

    // 2. Inbox + quick capture + inline natural-date scheduling + processed banner
    await page.getByTestId('nav-inbox').click();
    await expect(page.getByTestId('inbox-view')).toBeVisible();
    await assertZeroOverflowAndNoDialogs(page);

    await page.getByTestId('quick-entry-trigger').click();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await page.getByTestId('qe-title').fill('Triage QA checklist');
    await page.getByTestId('qe-title').press('Enter');
    await expect(page.getByTestId('qe-card')).toBeHidden();
    await expect(page.getByTestId('inbox-task-list')).toContainText('Triage QA checklist');
    await expect(page.getByTestId('nav-count-inbox')).toHaveText('1');

    const firstDatePill = page.locator('[data-testid^="inbox-date-pill-"]').first();
    await firstDatePill.click();
    const nlInput = page.locator('[data-testid^="inbox-date-input-"]').first();
    await nlInput.fill('today');
    await nlInput.press('Enter');
    await expect(page.getByTestId('inbox-processed-banner')).toContainText('Processed 1 item');

    // Return to Today to verify Flat <-> Grouped toggle with populated Today list
    await page.getByTestId('nav-today').click();
    await expect(page.getByTestId('today-flat-list')).toContainText('Triage QA checklist');
    await page.getByTestId('today-group-toggle').click();
    await expect(page.getByTestId('today-grouped-list')).toBeVisible();
    await page.getByTestId('today-group-toggle').click();
    await expect(page.getByTestId('today-flat-list')).toBeVisible();
    await assertZeroOverflowAndNoDialogs(page);

    // 3. Upcoming: · Clear inline day folding + inline + Plan here
    await page.getByTestId('nav-upcoming').click();
    await expect(page.getByTestId('upcoming-view')).toBeVisible();
    await expect(page.getByTestId('upcoming-day-1')).toHaveAttribute('data-clear', 'true');
    await expect(page.getByTestId('upcoming-clear-1')).toHaveText('· Clear');
    await expect(page.getByTestId('upcoming-day-2')).toHaveAttribute('data-clear', 'true');
    await assertZeroOverflowAndNoDialogs(page);

    await page.getByTestId('upcoming-plan-here-1').click({ force: true });
    await page.getByTestId('upcoming-plan-input-1').fill('Tomorrow roadmap sync');
    await page.getByTestId('upcoming-plan-input-1').press('Enter');
    await expect(page.getByTestId('upcoming-day-1')).toHaveAttribute('data-clear', 'false');
    await expect(page.getByTestId('upcoming-day-1')).toContainText('Tomorrow roadmap sync');
    await expect(page.getByTestId('upcoming-clear-2')).toHaveText('· Clear');

    // 4. Anytime, Someday, Logbook, Trash navigation + zero overflow
    await page.getByTestId('nav-anytime').click();
    await expect(page.getByTestId('anytime-view')).toBeVisible();
    await expect(page.getByTestId('anytime-loose-list')).toContainText('Triage QA checklist');
    await expect(page.getByTestId('today-star-marker').first()).toBeVisible();
    await assertZeroOverflowAndNoDialogs(page);

    await page.getByTestId('nav-someday').click();
    await expect(page.getByTestId('someday-view')).toBeVisible();
    await assertZeroOverflowAndNoDialogs(page);

    await page.getByTestId('nav-logbook').click();
    await expect(page.getByTestId('logbook-view')).toBeVisible();
    await expect(page.getByTestId('logbook-filter-all')).toBeVisible();
    await expect(page.getByTestId('logbook-filter-completed')).toBeVisible();
    await expect(page.getByTestId('logbook-filter-canceled')).toBeVisible();
    await assertZeroOverflowAndNoDialogs(page);

    await page.getByTestId('nav-trash').click();
    await expect(page.getByTestId('trash-view')).toBeVisible();
    await assertZeroOverflowAndNoDialogs(page);

    // 5. Inline + New List creator (Area + Project nested under Area, zero <dialog>)
    await page.getByTestId('new-list-trigger').click();
    await expect(page.getByTestId('inline-list-creator')).toBeVisible();
    await assertZeroOverflowAndNoDialogs(page);

    await page.getByTestId('rc-tab-area').click();
    await page.getByTestId('rc-name').fill('QA Area');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-area')).toContainText('QA Area');

    await page.getByTestId('new-list-trigger').click();
    await expect(page.getByTestId('inline-list-creator')).toBeVisible();
    await page.getByTestId('rc-name').fill('QA Project');
    const areaSelect = page.getByTestId('rc-area');
    await areaSelect.selectOption({ label: 'QA Area' });
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-project')).toContainText('QA Project');
    await assertZeroOverflowAndNoDialogs(page);

    // Verify nested project collapses and expands under its Area in the sidebar
    const areaToggle = page.locator('[data-testid^="toggle-area-"]').first();
    const projectNavItem = page.locator('[data-testid^="nav-project-"]').filter({
      hasText: 'QA Project',
    });
    await expect(projectNavItem).toBeVisible();
    await areaToggle.click();
    await expect(projectNavItem).toBeHidden();
    await areaToggle.click();
    await expect(projectNavItem).toBeVisible();

    // 6. Focus Mode ('F') collapses and restores sidebar cleanly
    await page.getByTestId('nav-today').click();
    await page.getByTestId('today-view').click();
    const sidebarBefore = await page.getByTestId('sidebar').boundingBox();
    expect(sidebarBefore).not.toBeNull();
    expect(sidebarBefore!.width).toBeGreaterThanOrEqual(200);

    await page.keyboard.press('f');
    await expect(page.getByTestId('shell')).toHaveClass(/focus-mode/);
    await expect
      .poll(async () => (await page.getByTestId('sidebar').boundingBox())?.width ?? -1)
      .toBeLessThanOrEqual(1);
    await assertZeroOverflowAndNoDialogs(page);

    await page.keyboard.press('f');
    await expect(page.getByTestId('shell')).not.toHaveClass(/focus-mode/);
    await expect
      .poll(async () => (await page.getByTestId('sidebar').boundingBox())?.width ?? 0)
      .toBeGreaterThanOrEqual(200);
    await assertZeroOverflowAndNoDialogs(page);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
}
