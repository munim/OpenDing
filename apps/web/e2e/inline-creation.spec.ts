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

for (const themeId of THEMES) {
  test(`consecutive Enter inline task creation across all views + BatchDock + QuickEntry parity in ${themeId}`, async ({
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

    // 1. Today (daytime) via BatchDock "+ New To-Do" -> 3 consecutive tasks, empty Enter & Escape dismiss
    await expect(page.getByTestId('today-view')).toBeVisible();
    await page.getByTestId('dock-new-task').click();
    const todayInput = page.getByTestId('today-inline-composer-input');
    await createConsecutiveInlineTasks(page, todayInput, page.getByTestId('today-flat-list'), [
      'Today alpha',
      'Today beta',
      'Today gamma',
    ]);
    await expect(page.getByTestId('nav-count-today')).toHaveText('3');

    // Empty Enter exits inline composer cleanly
    await page.keyboard.press('Enter');
    await expect(page.getByTestId('today-inline-composer')).toHaveCount(0);

    // Re-open via inline trigger, then exit via Escape
    await page.getByTestId('today-inline-create-btn').click();
    await expect(todayInput).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('today-inline-composer')).toHaveCount(0);

    // 2. This Evening consecutive inline creation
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

    // Open Today inline composer then switch route -> verify route switch resets inline creation
    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('today-inline-composer')).toBeVisible();

    // 3. Inbox via BatchDock "+ New To-Do" -> consecutive creation -> Escape dismiss
    await page.getByTestId('nav-inbox').click();
    await expect(page.getByTestId('inbox-view')).toBeVisible();
    await expect(page.getByTestId('inbox-inline-composer')).toHaveCount(0);

    await page.getByTestId('dock-new-task').click();
    const inboxInput = page.getByTestId('inbox-inline-composer-input');
    await createConsecutiveInlineTasks(page, inboxInput, page.getByTestId('inbox-task-list'), [
      'Inbox one',
      'Inbox two',
    ]);
    await expect(page.getByTestId('nav-count-inbox')).toHaveText('2');
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('inbox-inline-composer')).toHaveCount(0);

    // 4. Anytime via BatchDock "+ New To-Do" -> consecutive creation -> empty Enter dismiss
    await page.getByTestId('nav-anytime').click();
    await expect(page.getByTestId('anytime-view')).toBeVisible();
    await expect(page.getByTestId('anytime-inline-composer')).toHaveCount(0);

    await page.getByTestId('dock-new-task').click();
    const anytimeInput = page.getByTestId('anytime-inline-composer-input');
    await createConsecutiveInlineTasks(page, anytimeInput, page.getByTestId('anytime-loose-list'), [
      'Anytime one',
      'Anytime two',
    ]);
    await page.keyboard.press('Enter');
    await expect(page.getByTestId('anytime-inline-composer')).toHaveCount(0);

    // 5. Project (root unheaded AND inside a heading)
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-name').fill('Inline Roadmap');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-project')).toContainText('Inline Roadmap');

    await page.getByTestId('dock-new-task').click();
    const projRootInput = page.getByTestId('project-inline-composer-input');
    await createConsecutiveInlineTasks(
      page,
      projRootInput,
      page.getByTestId('project-unheaded-list'),
      ['Project root A', 'Project root B'],
    );
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('project-inline-composer')).toHaveCount(0);

    // Add a heading via BatchDock and create consecutive tasks inside that heading
    await page.getByTestId('dock-new-heading').click();
    await page.getByTestId('dock-heading-input').fill('Phase One');
    await page.getByTestId('dock-heading-submit').click();

    const headingSection = page
      .locator('[data-testid^="project-heading-section-"]')
      .filter({ hasText: 'Phase One' })
      .first();
    await expect(headingSection).toBeVisible();
    const headingId = await headingSection.getAttribute('data-heading-id');
    expect(headingId).toBeTruthy();

    await page.getByTestId(`heading-add-task-${headingId}`).click();
    const headingInput = page.getByTestId(`heading-inline-composer-${headingId}-input`);
    await createConsecutiveInlineTasks(page, headingInput, headingSection, [
      'Heading task 1',
      'Heading task 2',
    ]);
    await expect(page.getByTestId('project-unheaded-list')).not.toContainText('Heading task 1');

    // Empty Enter exits heading composer
    await page.keyboard.press('Enter');
    await expect(page.getByTestId(`heading-inline-composer-${headingId}`)).toHaveCount(0);

    // Re-open heading composer, then Escape exits cleanly
    await page.getByTestId(`heading-add-task-${headingId}`).click();
    await expect(headingInput).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId(`heading-inline-composer-${headingId}`)).toHaveCount(0);

    // 6. Area via BatchDock "+ New To-Do" -> consecutive creation -> Escape dismiss
    await page.getByTestId('new-list-trigger').click();
    await page.getByTestId('rc-tab-area').click();
    await page.getByTestId('rc-name').fill('Operations');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('special-view-area')).toContainText('Operations');

    await page.getByTestId('dock-new-task').click();
    const areaInput = page.getByTestId('area-inline-composer-input');
    await createConsecutiveInlineTasks(page, areaInput, page.getByTestId('area-loose-list'), [
      'Area task 1',
      'Area task 2',
    ]);
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('area-inline-composer')).toHaveCount(0);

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

    const modKey = await getModKey(page);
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
