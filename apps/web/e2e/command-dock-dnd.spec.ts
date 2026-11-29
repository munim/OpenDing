import { expect, test, type Page } from '@playwright/test';

async function getModKey(page: Page): Promise<'Meta' | 'Control'> {
  const isMac = await page.evaluate(() =>
    /mac|iphone|ipad|ipod/i.test(navigator.platform || navigator.userAgent || ''),
  );
  return isMac ? 'Meta' : 'Control';
}

async function captureTodayTask(page: Page, title: string): Promise<void> {
  await page.getByTestId('schedule-popover-trigger').click();
  await page.getByTestId('schedule-surface').getByRole('button', { name: 'Today' }).click();
  await page.getByTestId('quick-capture-input').fill(title);
  await page.getByTestId('quick-capture-submit').click();
  await expect(page.getByTestId('today-flat-list')).toContainText(title);
}

test('desktop Command Palette (⌘K v59), Continue Search Deep Search, type-to-search, and ShortcutsHub', async ({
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

  // Seed a project + a task with notes + a logged completed task for Stage-2 Deep Search
  await page.getByTestId('new-list-trigger').click();
  await page.getByTestId('rc-name').fill('Nebula Roadmap');
  await page.getByTestId('rc-save').click();
  await expect(page.getByTestId('special-view-project')).toBeVisible();

  await page.getByTestId('nav-today').click();
  await captureTodayTask(page, 'Prepare launch brief');
  await captureTodayTask(page, 'Retire legacy cluster');

  // Add notes to "Prepare launch brief"
  const briefRow = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Prepare launch brief' });
  await briefRow.dblclick();
  const card = page.getByTestId('task-editor-card');
  await expect(card).toBeVisible();
  await card.getByTestId('task-editor-notes-input').fill('Calibrate quantum telemetry beacon');
  await page.getByTestId('today-status-strip').click();
  await expect(card).toBeHidden();

  // Complete & log "Retire legacy cluster" into Logbook
  const legacyRow = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Retire legacy cluster' });
  await legacyRow.locator('button.chk').click();
  await expect(page.getByTestId('log-completed-btn')).toBeVisible();
  await page.getByTestId('log-completed-btn').click();
  await expect(page.getByTestId('today-flat-list')).not.toContainText('Retire legacy cluster');

  // 1. Open Command Palette via ⌘K (or Ctrl+K on Linux CI)
  const modKey = await getModKey(page);
  await page.keyboard.press(`${modKey}+k`);
  const palette = page.getByTestId('command-palette');
  await expect(palette).toBeVisible();
  await expect(page.getByTestId('command-palette-footer')).toHaveText('⌘K');

  // Zero native <dialog> & calm inset highlight (not harsh solid fill)
  const palStyle = await page.evaluate(() => {
    const active = document.querySelector<HTMLElement>('.pal-item.active');
    const cs = active ? getComputedStyle(active) : null;
    return {
      dialogCount: document.querySelectorAll('dialog').length,
      activeAttr: active?.getAttribute('data-pal-active'),
      boxShadow: cs?.boxShadow ?? '',
    };
  });
  expect(palStyle.dialogCount).toBe(0);
  expect(palStyle.activeAttr).toBe('true');
  expect(palStyle.boxShadow).toContain('inset');

  await page.keyboard.press('ArrowDown');
  await expect(palette.locator('.pal-item').nth(1)).toHaveAttribute('data-pal-active', 'true');
  await page.keyboard.press('ArrowUp');
  await expect(palette.locator('.pal-item').nth(0)).toHaveAttribute('data-pal-active', 'true');

  // Verify scope tabs & Tab keyboard cycling
  await expect(page.getByTestId('pal-scope-all')).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByTestId('pal-scope-lists')).toBeVisible();
  await expect(page.getByTestId('pal-scope-tasks')).toBeVisible();
  await expect(page.getByTestId('pal-scope-tags')).toBeVisible();
  await expect(page.getByTestId('pal-scope-actions')).toBeVisible();

  await page.keyboard.press('Tab');
  await expect(page.getByTestId('pal-scope-lists')).toHaveAttribute('aria-selected', 'true');
  await expect(palette).toContainText('Nebula Roadmap');

  await page.keyboard.press('ArrowRight');
  await expect(page.getByTestId('pal-scope-tasks')).toHaveAttribute('aria-selected', 'true');

  // Return to All and verify Stage-1 vs Stage-2 Deep Search on notes
  await page.getByTestId('pal-scope-all').click();
  const palInput = page.getByTestId('command-palette-input');
  await palInput.fill('quantum');
  await expect(page.getByTestId('command-palette-list')).not.toContainText('Prepare launch brief');

  // Trigger Stage-2 Deep Search via Continue Search…
  await page.getByTestId('pal-continue-search').click();
  await expect(page.getByTestId('pal-deep-badge')).toBeVisible();
  await expect(page.getByTestId('command-palette-list')).toContainText('Prepare launch brief');
  await expect(page.getByTestId('command-palette-list')).toContainText('Note:');

  // Stage-2 Deep Search also finds Logbook items
  await palInput.fill('legacy');
  await expect(page.getByTestId('command-palette-list')).toContainText('Retire legacy cluster');
  await expect(page.getByTestId('command-palette-list')).toContainText('Logbook');

  // Close with Esc
  await page.keyboard.press('Escape');
  await expect(palette).toBeHidden();

  // 2. Global type-to-search opens pre-seeded palette while preserving single-key shortcuts ('f', '?')
  await page.getByTestId('today-status-strip').click();
  await page.keyboard.press('f');
  await expect(page.getByTestId('shell')).toHaveClass(/focus-mode/);
  await expect(palette).toBeHidden();
  await page.keyboard.press('f');
  await expect(page.getByTestId('shell')).not.toHaveClass(/focus-mode/);

  await page.keyboard.press('q');
  await expect(palette).toBeVisible();
  await expect(palInput).toHaveValue('q');
  await page.keyboard.press('Escape');
  await expect(palette).toBeHidden();

  // 3. Inline full-sheet ShortcutsHub via '?' and sidebar trigger
  await page.keyboard.press('?');
  await expect(page.getByTestId('shortcuts-hub')).toBeVisible();
  await page.getByTestId('shortcuts-back').click();
  await expect(page.getByTestId('shortcuts-hub')).toBeHidden();

  await page.getByTestId('shortcuts-trigger').click();
  await expect(page.getByTestId('shortcuts-hub')).toBeVisible();
  await page.getByTestId('shortcuts-back').click();
  await expect(page.getByTestId('shortcuts-hub')).toBeHidden();

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});

test('desktop Shift+Click multi-select, BatchDock When + single-step Undo, and drag-to-Evening + reorder', async ({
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

  // Verify bottom scroll clearance (148px scroll padding + 112px paper fade)
  const clearance = await page.evaluate(() => {
    const zone = document.querySelector('.scroll-zone')!;
    const style = getComputedStyle(zone);
    const after = getComputedStyle(zone, '::after');
    return {
      paddingBottom: parseFloat(style.paddingBottom),
      afterHeight: parseFloat(after.height),
    };
  });
  expect(clearance.paddingBottom).toBe(148);
  expect(clearance.afterHeight).toBe(112);

  await captureTodayTask(page, 'First daytime task');
  await captureTodayTask(page, 'Second daytime task');
  await captureTodayTask(page, 'Third daytime task');

  const daytimeRows = page.getByTestId('today-flat-list').getByTestId('engine-task-row');
  await expect(daytimeRows).toHaveCount(3);

  // 1. Multi-select via Mod+Click on row 1, then Shift+Click on row 3 -> 3 selected
  const modKey = await getModKey(page);
  await daytimeRows.nth(0).click({ modifiers: [modKey] });
  await expect(page.getByTestId('selection-count')).toContainText('1 selected');
  await expect(page.getByTestId('task-editor-card')).toHaveCount(0);

  await daytimeRows.nth(2).click({ modifiers: ['Shift'] });
  await expect(page.getByTestId('selection-count')).toContainText('3 selected');
  await expect(daytimeRows.nth(0)).toHaveAttribute('data-selected', 'true');
  await expect(daytimeRows.nth(1)).toHaveAttribute('data-selected', 'true');
  await expect(daytimeRows.nth(2)).toHaveAttribute('data-selected', 'true');

  // Toggle middle task off -> 2 selected
  await daytimeRows.nth(1).click({ modifiers: [modKey] });
  await expect(page.getByTestId('selection-count')).toContainText('2 selected');
  await expect(daytimeRows.nth(1)).toHaveAttribute('data-selected', 'false');

  // Batch schedule both selected tasks to Tomorrow via BatchDock WhenPicker
  await page.getByTestId('dock-when').click();
  await expect(page.getByTestId('picker-when')).toBeVisible();
  await page.getByTestId('when-preset-tomorrow').click();

  // Only the unselected middle task remains in Today
  await expect(daytimeRows).toHaveCount(1);
  await expect(daytimeRows.first()).toContainText('Second daytime task');

  // Single-step ⌘Z Undo restores BOTH scheduled tasks back into Today in one press
  await expect(page.getByTestId('dock-undo')).not.toBeDisabled();
  await page.keyboard.press(`${modKey}+z`);
  await expect(daytimeRows).toHaveCount(3);

  // Clear selection via Esc
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('selection-count')).toHaveCount(0);

  // 2. Desktop drag-to-Evening (single task) and drag back to Daytime
  const firstRow = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'First daytime task' });
  const eveningZone = page.getByTestId('this-evening-section');

  await firstRow.dragTo(eveningZone);
  await expect(page.getByTestId('evening-task-list')).toContainText('First daytime task');
  await expect(page.getByTestId('today-flat-list')).not.toContainText('First daytime task');

  // Drag back to Daytime zone
  const eveningRow = page
    .getByTestId('evening-task-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'First daytime task' });
  await eveningRow.dragTo(page.getByTestId('daytime-zone'));
  await expect(page.getByTestId('today-flat-list')).toContainText('First daytime task');

  // 3. Multi-select batch drag-to-Evening + single-step Undo
  const freshRows = page.getByTestId('today-flat-list').getByTestId('engine-task-row');
  await expect(freshRows).toHaveCount(3);
  await freshRows.nth(0).click({ modifiers: [modKey] });
  await freshRows.nth(1).click({ modifiers: ['Shift'] });
  await expect(page.getByTestId('selection-count')).toContainText('2 selected');

  await freshRows.nth(0).dragTo(eveningZone);
  await expect(page.getByTestId('evening-task-list').getByTestId('engine-task-row')).toHaveCount(2);
  await expect(page.getByTestId('today-flat-list').getByTestId('engine-task-row')).toHaveCount(1);

  // Single-step Dock Undo restores both dragged items to Daytime
  await page.getByTestId('dock-undo').click();
  await expect(page.getByTestId('today-flat-list').getByTestId('engine-task-row')).toHaveCount(3);
  await page.keyboard.press('Escape');

  // 4. Row-to-row fractional OrderKey reorder: drag 3rd row onto upper half of 1st row
  const reorderRows = page.getByTestId('today-flat-list').getByTestId('engine-task-row');
  const firstTitleBefore = (await reorderRows.nth(0).locator('.spine-title').innerText()).trim();
  const thirdRow = reorderRows.nth(2);
  const topRow = reorderRows.nth(0);
  const thirdTitle = (await thirdRow.locator('.spine-title').innerText()).trim();
  const topBox = (await topRow.boundingBox())!;
  await thirdRow.dragTo(topRow, {
    targetPosition: { x: Math.round(topBox.width / 2), y: 4 },
  });
  await expect(reorderRows.nth(0).locator('.spine-title')).toHaveText(thirdTitle);

  // Single-step Undo reverts initial reorder of previously unpositioned tasks cleanly
  await page.keyboard.press(`${modKey}+z`);
  await expect(reorderRows.nth(0).locator('.spine-title')).toHaveText(firstTitleBefore);

  // 5. Select-all via Mod+A, batch drag onto Sidebar (Someday), and single-step Dock Undo
  await page.getByTestId('today-status-strip').click();
  await page.keyboard.press(`${modKey}+a`);
  await expect(page.getByTestId('selection-count')).toContainText('3 selected');
  await reorderRows.nth(0).dragTo(page.getByTestId('nav-someday'));
  await expect(page.getByTestId('today-flat-list').getByTestId('engine-task-row')).toHaveCount(0);

  await expect(page.getByTestId('dock-undo')).not.toBeDisabled();
  await page.getByTestId('dock-undo').click();
  await expect(page.getByTestId('today-flat-list').getByTestId('engine-task-row')).toHaveCount(3);
  await page.keyboard.press('Escape');

  // Zero horizontal overflow & zero <dialog>
  const layout = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
    dialogCount: document.querySelectorAll('dialog').length,
  }));
  expect(layout.scrollWidth).toBeLessThanOrEqual(layout.innerWidth);
  expect(layout.dialogCount).toBe(0);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});
