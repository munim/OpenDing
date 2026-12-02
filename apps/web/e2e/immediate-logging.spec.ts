import { expect, test, type Page } from '@playwright/test';

async function getModKey(page: Page): Promise<'Meta' | 'Control'> {
  const isMac = await page.evaluate(() => /Mac|iPhone|iPad/i.test(navigator.platform));
  return isMac ? 'Meta' : 'Control';
}

async function openDesktopPreferences(page: Page): Promise<void> {
  await page.getByTestId('surface-options-trigger').click();
  await expect(page.getByTestId('options-surface')).toBeVisible();
  await page.getByTestId('open-preferences-view').click();
  await expect(page.getByTestId('pref-section-logging')).toBeVisible();
}

async function openMobilePreferences(page: Page): Promise<void> {
  await page.getByTestId('mobile-menu').click();
  await expect(page.getByTestId('mobile-lists-drawer')).toBeVisible();
  await page.getByTestId('drawer-prefs-btn').click();
  await expect(page.getByTestId('pref-section-logging')).toBeVisible();
}

test('desktop immediate logging default across views, triggers, clean Undo, and Manual reload persistence', async ({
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

  await page.goto('/');
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

  // 1. Fresh session defaults logMode to 'immediate' in Today and Settings
  await page.getByTestId('nav-today').click();
  await expect(page.getByTestId('today-view')).toBeVisible();
  await expect(page.getByTestId('today-log-mode-toggle')).toHaveText('Log: Immediate');

  await openDesktopPreferences(page);
  await expect(page.getByTestId('pref-active-log-mode')).toHaveText('immediate');
  await page.getByTestId('preferences-close').click();

  const captureInActiveView = async (rawInput: string): Promise<void> => {
    await page.getByTestId('dock-new-task').click();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await page.getByTestId('qe-title').fill(rawInput);
    await page.getByTestId('qe-save').click();
    await expect(page.getByTestId('qe-card')).toBeHidden();
  };

  const captureToday = async (title: string): Promise<void> => {
    await captureInActiveView(`${title} today`);
  };

  // 2. Today: checkbox immediate auto-log + toast Undo + Cmd/Ctrl+Z Undo
  await captureToday('Daily Checkbox Task');
  const todayCheckboxRow = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Daily Checkbox Task' });
  await expect(todayCheckboxRow).toBeVisible();

  await todayCheckboxRow.locator('button.chk').click();
  await expect(todayCheckboxRow).toHaveCount(0);
  await expect(page.getByTestId('toast')).toContainText('Completed "Daily Checkbox Task"');

  // Click Undo in toast -> restores open & unlogged in Today
  await page.getByTestId('toast').getByRole('button', { name: 'Undo' }).click();
  await expect(todayCheckboxRow).toBeVisible();
  await expect(todayCheckboxRow).not.toHaveClass(/completed/);

  // Complete again via Space on checkbox -> immediately logs -> Cmd/Ctrl+Z restores
  const modKey = await getModKey(page);
  await todayCheckboxRow.locator('button.chk').focus();
  await page.keyboard.press('Space');
  await expect(todayCheckboxRow).toHaveCount(0);

  await page.keyboard.press(`${modKey}+z`);
  await expect(todayCheckboxRow).toBeVisible();
  await expect(todayCheckboxRow).not.toHaveClass(/completed/);

  // Complete permanently via checkbox so it lands in Logbook
  await todayCheckboxRow.locator('button.chk').click();
  await expect(todayCheckboxRow).toHaveCount(0);

  // 3. TaskEditorCard checkbox & Cmd/Ctrl+K inside editor immediately log to Logbook
  await captureToday('Editor Card Checkbox Task');
  const editorChkRow = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Editor Card Checkbox Task' });
  await expect(editorChkRow).toBeVisible();
  await editorChkRow.dblclick();
  const card = page.getByTestId('task-editor-card');
  await expect(card).toBeVisible();
  await card.locator('button.te-card-chk').click();
  await expect(card).toBeHidden();
  await expect(editorChkRow).toHaveCount(0);

  // Stale selection & editingTaskId must be cleared: Mod+K does not reopen the logged task,
  // and typing still triggers type-to-search Quick Find.
  await page.keyboard.press(`${modKey}+k`);
  await expect(editorChkRow).toHaveCount(0);
  if (await page.getByTestId('command-palette').isVisible()) {
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('command-palette')).toBeHidden();
  }
  await page.keyboard.press('q');
  await expect(page.getByTestId('command-palette')).toBeVisible();
  await expect(page.getByTestId('command-palette-input')).toHaveValue('q');
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('command-palette')).toBeHidden();

  await captureToday('Editor ModK Task');
  const editorModKRow = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Editor ModK Task' });
  await expect(editorModKRow).toBeVisible();
  await editorModKRow.dblclick();
  await expect(card).toBeVisible();
  await page.keyboard.press(`${modKey}+k`);
  await expect(card).toBeHidden();
  await expect(editorModKRow).toHaveCount(0);

  // 4. Desktop Batch Complete (BatchDock Done) immediately logs & toast Undo restores all
  await captureToday('Batch Immediate One');
  await captureToday('Batch Immediate Two');
  const batchRowOne = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Batch Immediate One' });
  const batchRowTwo = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Batch Immediate Two' });
  await expect(batchRowOne).toBeVisible();
  await expect(batchRowTwo).toBeVisible();

  await batchRowOne.click({ modifiers: [modKey] });
  await batchRowTwo.click({ modifiers: ['Shift'] });
  await expect(page.getByTestId('selection-count')).toHaveCount(0);
  await expect(batchRowOne).toHaveAttribute('data-selected', 'true');
  await expect(batchRowTwo).toHaveAttribute('data-selected', 'true');
  await expect(page.getByTestId('dock-done')).not.toBeDisabled();

  await page.getByTestId('dock-done').click();
  await expect(batchRowOne).toHaveCount(0);
  await expect(batchRowTwo).toHaveCount(0);

  // Click Undo in batch completion toast -> restores both tasks open & unlogged in Today
  await page.getByTestId('toast').getByRole('button', { name: 'Undo' }).click();
  await expect(batchRowOne).toBeVisible();
  await expect(batchRowTwo).toBeVisible();
  await expect(batchRowOne).not.toHaveClass(/completed/);
  await expect(batchRowTwo).not.toHaveClass(/completed/);

  // 5. Cross-view immediate auto-log: Inbox, Anytime, Project, Area
  await page.getByTestId('nav-inbox').click();
  await expect(page.getByTestId('inbox-view')).toBeVisible();
  await captureInActiveView('Inbox Immediate Task');
  const inboxRow = page.getByTestId('engine-task-row').filter({ hasText: 'Inbox Immediate Task' });
  await expect(inboxRow).toBeVisible();
  await inboxRow.locator('button.chk').click();
  await expect(inboxRow).toHaveCount(0);

  await page.getByTestId('nav-anytime').click();
  await expect(page.getByTestId('anytime-view')).toBeVisible();
  const anytimeRow = page
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Batch Immediate One' });
  await expect(anytimeRow).toBeVisible();
  await anytimeRow.locator('button.chk').click();
  await expect(anytimeRow).toHaveCount(0);

  await page.getByTestId('new-list-trigger').click();
  await page.getByTestId('rc-name').fill('Immediate Log Project');
  await page.getByTestId('rc-save').click();
  await expect(page.getByTestId('special-view-project')).toBeVisible();
  await captureInActiveView('Project Immediate Task');
  const projectRow = page
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Project Immediate Task' });
  await expect(projectRow).toBeVisible();
  await projectRow.locator('button.chk').click();
  await expect(projectRow).toHaveCount(0);

  await page.getByTestId('new-list-trigger').click();
  await page.getByTestId('rc-tab-area').click();
  await page.getByTestId('rc-name').fill('Immediate Log Area');
  await page.getByTestId('rc-save').click();
  await expect(page.getByTestId('special-view-area')).toBeVisible();
  await captureInActiveView('Area Immediate Task');
  const areaRow = page.getByTestId('engine-task-row').filter({ hasText: 'Area Immediate Task' });
  await expect(areaRow).toBeVisible();
  await areaRow.locator('button.chk').click();
  await expect(areaRow).toHaveCount(0);

  // Confirm all completed tasks moved immediately into Logbook
  await page.getByTestId('nav-logbook').click();
  await expect(page.getByTestId('logbook-view')).toBeVisible();
  for (const title of [
    'Daily Checkbox Task',
    'Editor Card Checkbox Task',
    'Editor ModK Task',
    'Inbox Immediate Task',
    'Batch Immediate One',
    'Project Immediate Task',
    'Area Immediate Task',
  ]) {
    await expect(page.getByTestId('logbook-view')).toContainText(title);
  }

  // 6. Switch Logging Policy to Manual in Settings -> persists across reload & keeps completed tasks visible
  await openDesktopPreferences(page);
  await page.getByTestId('pref-log-manual').click();
  await expect(page.getByTestId('pref-active-log-mode')).toHaveText('manual');
  await page.getByTestId('preferences-close').click();

  await page.reload();
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
  expect(await page.evaluate(() => window.localStorage.getItem('opending-log-mode'))).toBe(
    'manual',
  );

  await page.getByTestId('nav-today').click();
  await expect(page.getByTestId('today-log-mode-toggle')).toHaveText('Log: Manual');

  await captureToday('Manual Mode Task');
  const manualRow = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Manual Mode Task' });
  await expect(manualRow).toBeVisible();

  await manualRow.locator('button.chk').click();
  await expect(manualRow).toBeVisible();
  await expect(manualRow).toHaveClass(/completed/);
  await expect(page.getByTestId('log-completed-btn')).toBeVisible();

  await page.getByTestId('log-completed-btn').click();
  await expect(manualRow).toHaveCount(0);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});

test('phone immediate logging default, mobile batch complete + Undo, and Settings Manual reload persistence', async ({
  page,
}, testInfo) => {
  test.skip(testInfo.project.name !== 'phone', 'Phone 390x844 check only');

  const consoleErrors: string[] = [];
  const pageErrors: string[] = [];
  page.on('console', (msg) => {
    if (msg.type() === 'error') consoleErrors.push(msg.text());
  });
  page.on('pageerror', (err) => {
    pageErrors.push(err.message);
  });

  await page.goto('/');
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

  // 1. Fresh mobile session defaults to 'immediate' in View Options and Settings
  await page.getByTestId('mtab-today').click();
  await expect(page.getByTestId('today-view')).toBeVisible();

  await page.getByTestId('mob-more-btn').click();
  await expect(page.getByTestId('mopt-log-mode')).toContainText('Immediate');
  await page.keyboard.press('Escape');

  await openMobilePreferences(page);
  await expect(page.getByTestId('pref-active-log-mode')).toHaveText('immediate');
  await page.getByTestId('preferences-close').click();

  const captureTodayMobile = async (title: string): Promise<void> => {
    await page.getByTestId('mtab-add').click();
    await expect(page.getByTestId('qe-card')).toBeVisible();
    await page.getByTestId('mob-quick-entry-input').fill(title);
    await page.getByTestId('mob-quick-entry-submit').click();
    await expect(page.getByTestId('qe-card')).toBeHidden();
  };

  // 2. Single row checkbox immediately logs to Logbook + toast Undo restores
  await captureTodayMobile('Mobile Single Immediate');
  const singleRow = page
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Mobile Single Immediate' });
  await expect(singleRow).toBeVisible();

  await singleRow.locator('button.chk').click();
  await expect(singleRow).toHaveCount(0);
  await page.getByTestId('toast').locator('.toast-action').click();
  await expect(singleRow).toBeVisible();
  await expect(singleRow).not.toHaveClass(/completed/);

  // 2b. MobileTaskEditor checkbox closes editor, restores mobile-tabbar, logs task, and toast Undo restores it
  await captureTodayMobile('Mobile Editor Immediate');
  const editorRow = page
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Mobile Editor Immediate' });
  await expect(editorRow).toBeVisible();

  await editorRow.locator('.mob-title').click();
  await editorRow.locator('.mob-title').click();
  const mobileEditor = page.getByTestId('inline-task-editor');
  await expect(mobileEditor).toBeVisible();
  await expect(page.getByTestId('mobile-tabbar')).toBeHidden();

  await mobileEditor.locator('button.mob-ed-chk').click();
  await expect(mobileEditor).toBeHidden();
  await expect(page.getByTestId('mobile-tabbar')).toBeVisible();
  await expect(editorRow).toHaveCount(0);

  await page.getByTestId('toast').locator('.toast-action').click();
  await expect(editorRow).toBeVisible();
  await expect(editorRow).not.toHaveClass(/completed/);

  // Complete again inside MobileTaskEditor and confirm it landed in Logbook
  await editorRow.locator('.mob-title').click();
  await editorRow.locator('.mob-title').click();
  await expect(mobileEditor).toBeVisible();
  await mobileEditor.locator('button.mob-ed-chk').click();
  await expect(mobileEditor).toBeHidden();
  await expect(page.getByTestId('mobile-tabbar')).toBeVisible();
  await expect(editorRow).toHaveCount(0);

  await page.getByTestId('mobile-menu').click();
  await expect(page.getByTestId('mobile-lists-drawer')).toBeVisible();
  await page.getByTestId('drawer-nav-logbook').click();
  await expect(page.getByTestId('logbook-view')).toContainText('Mobile Editor Immediate');
  await page.getByTestId('mtab-today').click();
  await expect(page.getByTestId('today-view')).toBeVisible();

  // 3. Mobile multi-select batch complete immediately logs + toast Undo restores both
  await captureTodayMobile('Mobile Batch Immediate');
  const secondRow = page
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Mobile Batch Immediate' });
  await expect(secondRow).toBeVisible();

  await page.getByTestId('mob-more-btn').click();
  await page.getByTestId('mopt-select-mode').click();
  await singleRow.locator('.mob-title').click();
  await secondRow.locator('.mob-title').click();
  await expect(page.getByTestId('mob-select-count')).toContainText('2 selected');

  await page.getByTestId('batch-btn-complete').click();
  await expect(singleRow).toHaveCount(0);
  await expect(secondRow).toHaveCount(0);

  await page.getByTestId('toast').locator('.toast-action').click();
  await expect(singleRow).toBeVisible();
  await expect(secondRow).toBeVisible();
  await expect(singleRow).not.toHaveClass(/completed/);
  await expect(secondRow).not.toHaveClass(/completed/);

  // 4. Switch Logging Policy to Manual in Settings -> syncs immediately to mobile options + persists across reload
  await openMobilePreferences(page);
  await page.getByTestId('pref-log-manual').click();
  await expect(page.getByTestId('pref-active-log-mode')).toHaveText('manual');
  await page.getByTestId('preferences-close').click();

  await page.getByTestId('mob-more-btn').click();
  await expect(page.getByTestId('mopt-log-mode')).toContainText('Manual');
  await page.keyboard.press('Escape');

  await page.reload();
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
  expect(await page.evaluate(() => window.localStorage.getItem('opending-log-mode'))).toBe(
    'manual',
  );

  await page.getByTestId('mtab-today').click();
  await page.getByTestId('mob-more-btn').click();
  await expect(page.getByTestId('mopt-log-mode')).toContainText('Manual');
  await page.keyboard.press('Escape');

  const persistedRow = page
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Mobile Single Immediate' });
  await expect(persistedRow).toBeVisible();
  await persistedRow.locator('button.chk').click();
  await expect(persistedRow).toBeVisible();
  await expect(persistedRow).toHaveClass(/completed/);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});
