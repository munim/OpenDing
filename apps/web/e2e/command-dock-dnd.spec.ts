import { expect, test, type Page } from '@playwright/test';

async function getModKey(page: Page): Promise<'Meta' | 'Control'> {
  const isMac = await page.evaluate(() =>
    /mac|iphone|ipad|ipod/i.test(navigator.platform || navigator.userAgent || ''),
  );
  return isMac ? 'Meta' : 'Control';
}

async function captureViaQuickEntry(page: Page, title: string): Promise<void> {
  await page.getByTestId('dock-new-task').click();
  await expect(page.getByTestId('qe-card')).toBeVisible();
  await page.getByTestId('qe-title').fill(title);
  await page.getByTestId('qe-title').press('Enter');
  await expect(page.getByTestId('qe-card')).toBeHidden();
}

async function captureTodayTask(page: Page, title: string): Promise<void> {
  await captureViaQuickEntry(page, title);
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

  // Complete "Retire legacy cluster" — immediately logs to Logbook in default immediate mode
  const legacyRow = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Retire legacy cluster' });
  await legacyRow.locator('button.chk').click();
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

  // 1. Multi-select via Mod+Click on row 1, then Shift+Click on row 3 -> 3 selected without dock shift
  const dockNewBoxBefore = (await page.getByTestId('dock-new-task').boundingBox())!;
  const dockWhenBoxBefore = (await page.getByTestId('dock-when').boundingBox())!;
  const modKey = await getModKey(page);
  await daytimeRows.nth(0).click({ modifiers: [modKey] });
  await expect(page.getByTestId('selection-count')).toHaveCount(0);
  await expect(daytimeRows.nth(0)).toHaveAttribute('data-selected', 'true');
  await expect(page.getByTestId('dock-when')).not.toBeDisabled();
  await expect(page.getByTestId('task-editor-card')).toHaveCount(0);

  const dockNewBoxAfter1 = (await page.getByTestId('dock-new-task').boundingBox())!;
  const dockWhenBoxAfter1 = (await page.getByTestId('dock-when').boundingBox())!;
  expect(Math.abs(dockNewBoxAfter1.x - dockNewBoxBefore.x)).toBeLessThanOrEqual(0.5);
  expect(Math.abs(dockWhenBoxAfter1.x - dockWhenBoxBefore.x)).toBeLessThanOrEqual(0.5);

  await daytimeRows.nth(2).click({ modifiers: ['Shift'] });
  await expect(page.getByTestId('selection-count')).toHaveCount(0);
  await expect(daytimeRows.nth(0)).toHaveAttribute('data-selected', 'true');
  await expect(daytimeRows.nth(1)).toHaveAttribute('data-selected', 'true');
  await expect(daytimeRows.nth(2)).toHaveAttribute('data-selected', 'true');

  // Toggle middle task off -> 2 selected (verify overflow menu batch counts)
  const middleTitle = (await daytimeRows.nth(1).locator('.spine-title').innerText()).trim();
  await daytimeRows.nth(1).click({ modifiers: [modKey] });
  await expect(daytimeRows.nth(1)).toHaveAttribute('data-selected', 'false');
  await page.getByTestId('dock-more').click();
  await expect(page.getByTestId('dock-duplicate')).toContainText('Duplicate (2)');
  await expect(page.getByTestId('dock-trash')).toContainText('Move to Trash (2)');
  await page.keyboard.press('Escape');

  // Batch schedule both selected tasks to Tomorrow via BatchDock WhenPicker
  await page.getByTestId('dock-when').click();
  await expect(page.getByTestId('picker-when')).toBeVisible();
  await page.getByTestId('when-preset-tomorrow').click();

  // Only the unselected middle task remains in Today
  await expect(daytimeRows).toHaveCount(1);
  await expect(daytimeRows.first()).toContainText(middleTitle);

  // Single-step ⌘Z Undo restores BOTH scheduled tasks back into Today in one press
  await expect(page.getByTestId('dock-undo')).not.toBeDisabled();
  await page.keyboard.press(`${modKey}+z`);
  await expect(daytimeRows).toHaveCount(3);

  // Clear selection via Esc
  await page.keyboard.press('Escape');
  await expect(
    page.locator('[data-testid="today-flat-list"] [data-testid="engine-task-row"][data-selected="true"]'),
  ).toHaveCount(0);
  await expect(page.getByTestId('dock-when')).toBeDisabled();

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
  await expect(
    page.locator('[data-testid="today-flat-list"] [data-testid="engine-task-row"][data-selected="true"]'),
  ).toHaveCount(2);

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
  await expect(
    page.locator('[data-testid="today-flat-list"] [data-testid="engine-task-row"][data-selected="true"]'),
  ).toHaveCount(3);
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

test('desktop project heading DnD: empty heading Drop here, zero layout shift, header exclusion, and non-empty heading row drop', async ({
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

  // 1. Create a project with tasks and an empty heading
  await page.getByTestId('new-list-trigger').click();
  await page.getByTestId('rc-name').fill('Heading DnD Launch');
  await page.getByTestId('rc-save').click();
  await expect(page.getByTestId('special-view-project')).toContainText('Heading DnD Launch');

  await captureViaQuickEntry(page, 'First heading task');
  await expect(page.getByTestId('project-unheaded-list')).toContainText('First heading task');

  await captureViaQuickEntry(page, 'Second heading task');
  await expect(page.getByTestId('project-unheaded-list')).toContainText('Second heading task');

  await page.getByTestId('proj-more-btn').click();
  await page.getByTestId('proj-menu-add-heading').click();
  await expect(page.getByTestId('inline-heading-form')).toBeVisible();
  await page.getByTestId('inline-heading-input').fill('Launch Gate');
  await page.getByTestId('inline-heading-submit').click();

  const headingSection = page.locator('[data-testid^="project-heading-section-"]').first();
  const headingHeader = headingSection.locator('.proj-sec-head');
  const headingDropzone = headingSection.locator('[data-heading-dropzone]');
  await expect(headingSection).toBeVisible();
  await expect(headingDropzone).toHaveText('No active tasks under this heading.');
  await expect(headingDropzone).not.toHaveClass(/heading-drop-ready/);
  await expect(headingDropzone).not.toHaveClass(/drop-target-active/);

  const unheadedList = page.getByTestId('project-unheaded-list');
  const firstRow = unheadedList
    .getByTestId('engine-task-row')
    .filter({ hasText: 'First heading task' });
  const firstRowTitle = firstRow.locator('.spine-title');

  // Measure empty heading dropzone geometry before drag
  const beforeDropzoneBox = await headingDropzone.boundingBox();
  expect(beforeDropzoneBox).not.toBeNull();

  // 2 & 3. Start dragging first task over .proj-sec-head:
  // - Empty heading body shows "Drop here" with .heading-drop-ready and zero layout shift
  // - .proj-sec-head is excluded (no .drop-target-active, drop does not move task)
  const firstRowBox = (await firstRowTitle.boundingBox())!;
  const headerBox = (await headingHeader.boundingBox())!;

  await page.mouse.move(
    firstRowBox.x + firstRowBox.width / 2,
    firstRowBox.y + firstRowBox.height / 2,
  );
  await page.mouse.down();
  await page.mouse.move(headerBox.x + headerBox.width / 2, headerBox.y + headerBox.height / 2, {
    steps: 8,
  });

  await expect(page.locator('body')).toHaveClass(/is-dragging-task/);
  await expect(headingDropzone).toHaveText('Drop here');
  await expect(headingDropzone).toHaveClass(/heading-drop-ready/);
  await expect(headingHeader).not.toHaveClass(/drop-target-active/);
  await expect(headingDropzone).not.toHaveClass(/drop-target-active/);

  const duringDragDropzoneBox = await headingDropzone.boundingBox();
  expect(duringDragDropzoneBox).not.toBeNull();
  expect(Math.abs(duringDragDropzoneBox!.height - beforeDropzoneBox!.height)).toBeLessThanOrEqual(
    0.5,
  );
  expect(Math.abs(duringDragDropzoneBox!.y - beforeDropzoneBox!.y)).toBeLessThanOrEqual(0.5);

  // Release onto .proj-sec-head — must NOT move task into heading and must clean up prompt
  await page.mouse.up();
  await expect(page.locator('body')).not.toHaveClass(/is-dragging-task/);
  await expect(headingDropzone).toHaveText('No active tasks under this heading.');
  await expect(headingDropzone).not.toHaveClass(/heading-drop-ready/);
  await expect(headingHeader).not.toHaveClass(/drop-target-active/);
  await expect(headingSection.getByTestId('engine-task-row')).toHaveCount(0);
  await expect(unheadedList.getByTestId('engine-task-row')).toHaveCount(2);

  // 4a. Drag first task onto [data-heading-dropzone] — highlights active dropzone and moves task in
  const freshFirstBox = (await firstRowTitle.boundingBox())!;
  const dropzoneBox = (await headingDropzone.boundingBox())!;
  await page.mouse.move(
    freshFirstBox.x + freshFirstBox.width / 2,
    freshFirstBox.y + freshFirstBox.height / 2,
  );
  await page.mouse.down();
  await page.mouse.move(
    dropzoneBox.x + dropzoneBox.width / 2,
    dropzoneBox.y + dropzoneBox.height / 2,
    { steps: 8 },
  );

  await expect(headingDropzone).toHaveText('Drop here');
  await expect(headingDropzone).toHaveClass(/heading-drop-ready/);
  await expect(headingDropzone).toHaveClass(/drop-target-active/);

  const activeDropzoneBox = await headingDropzone.boundingBox();
  expect(activeDropzoneBox).not.toBeNull();
  expect(Math.abs(activeDropzoneBox!.height - beforeDropzoneBox!.height)).toBeLessThanOrEqual(0.5);
  expect(Math.abs(activeDropzoneBox!.y - beforeDropzoneBox!.y)).toBeLessThanOrEqual(0.5);

  await page.mouse.up();
  await expect(page.locator('body')).not.toHaveClass(/is-dragging-task/);
  await expect(headingSection.getByTestId('engine-task-row')).toHaveCount(1);
  await expect(headingSection).toContainText('First heading task');
  await expect(headingDropzone).toHaveCount(0);
  await expect(unheadedList.getByTestId('engine-task-row')).toHaveCount(1);

  // 4b. Drop second task onto the existing task row inside the non-empty heading
  const secondRow = unheadedList
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Second heading task' });
  const headedFirstRow = headingSection
    .getByTestId('engine-task-row')
    .filter({ hasText: 'First heading task' });

  await secondRow.dragTo(headedFirstRow);
  await expect(headingSection.getByTestId('engine-task-row')).toHaveCount(2);
  await expect(headingSection).toContainText('First heading task');
  await expect(headingSection).toContainText('Second heading task');
  await expect(unheadedList).toHaveCount(0);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});

test('desktop project heading reorder DnD: moves heading with grouped tasks, preserves task order, isolates from task Drop here, and persists across reload', async ({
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

  // 1. Create project
  await page.getByTestId('new-list-trigger').click();
  await page.getByTestId('rc-name').fill('Heading Reorder Project');
  await page.getByTestId('rc-save').click();
  await expect(page.getByTestId('special-view-project')).toContainText('Heading Reorder Project');

  // 2. Create 3 headings: Discovery, Build, Launch (Launch remains empty to verify no "Drop here" on heading drag)
  for (const title of ['Discovery', 'Build', 'Launch']) {
    await page.getByTestId('proj-more-btn').click();
    await page.getByTestId('proj-menu-add-heading').click();
    await expect(page.getByTestId('inline-heading-form')).toBeVisible();
    await page.getByTestId('inline-heading-input').fill(title);
    await page.getByTestId('inline-heading-submit').click();
  }

  const headingSections = page.locator('[data-testid^="project-heading-section-"]');
  await expect(headingSections).toHaveCount(3);

  const getHeadingTitles = async (): Promise<string[]> =>
    headingSections.locator('.heading-title-btn').evaluateAll((els) =>
      els.map((el) => (el.textContent ?? '').trim()),
    );

  expect(await getHeadingTitles()).toEqual(['Discovery', 'Build', 'Launch']);

  // 3. Add 2 tasks to Discovery and 2 tasks to Build (preserve relative order inside each)
  for (const title of ['Disc Task 1', 'Disc Task 2', 'Build Task 1', 'Build Task 2']) {
    await captureViaQuickEntry(page, title);
    await expect(page.getByTestId('project-unheaded-list')).toContainText(title);
  }

  const discoverySection = headingSections.filter({ hasText: 'Discovery' });
  const buildSection = headingSections.filter({ hasText: 'Build' });
  const launchSection = headingSections.filter({ hasText: 'Launch' });
  const unheadedList = page.getByTestId('project-unheaded-list');

  // Assign Disc Task 1 into empty Discovery dropzone, then Disc Task 2 below Disc Task 1
  await unheadedList
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Disc Task 1' })
    .dragTo(discoverySection.locator('[data-heading-dropzone]'));
  await expect(discoverySection.getByTestId('engine-task-row')).toHaveCount(1);

  const discRow1 = discoverySection
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Disc Task 1' });
  const discRow1Box = (await discRow1.boundingBox())!;
  await unheadedList
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Disc Task 2' })
    .dragTo(discRow1, {
      targetPosition: { x: discRow1Box.width / 2, y: discRow1Box.height - 4 },
    });
  await expect(discoverySection.getByTestId('engine-task-row')).toHaveCount(2);

  // Assign Build Task 1 into empty Build dropzone, then Build Task 2 below Build Task 1
  await unheadedList
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Build Task 1' })
    .dragTo(buildSection.locator('[data-heading-dropzone]'));
  await expect(buildSection.getByTestId('engine-task-row')).toHaveCount(1);

  const buildRow1 = buildSection
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Build Task 1' });
  const buildRow1Box = (await buildRow1.boundingBox())!;
  await unheadedList
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Build Task 2' })
    .dragTo(buildRow1, {
      targetPosition: { x: buildRow1Box.width / 2, y: buildRow1Box.height - 4 },
    });
  await expect(buildSection.getByTestId('engine-task-row')).toHaveCount(2);

  const getTasksInSection = async (section: ReturnType<typeof page.locator>): Promise<string[]> =>
    section
      .getByTestId('engine-task-row')
      .locator('.spine-title')
      .evaluateAll((els) => els.map((el) => (el.textContent ?? '').trim()));

  const discOrderBefore = await getTasksInSection(discoverySection);
  const buildOrderBefore = await getTasksInSection(buildSection);
  expect(discOrderBefore).toEqual(['Disc Task 1', 'Disc Task 2']);
  expect(buildOrderBefore).toEqual(['Build Task 1', 'Build Task 2']);

  // 4. Dragging from .archive-heading-btn must NOT initiate heading drag or reorder headings
  const discoveryHeader = discoverySection.locator('.proj-sec-head');
  const buildHeader = buildSection.locator('.proj-sec-head');
  const launchDropzone = launchSection.locator('[data-heading-dropzone]');
  const discoveryArchiveBtn = discoverySection.locator('.archive-heading-btn');

  await discoveryHeader.hover();
  const archiveBtnBox = (await discoveryArchiveBtn.boundingBox())!;
  const buildHeadBox = (await buildHeader.boundingBox())!;

  await page.mouse.move(
    archiveBtnBox.x + archiveBtnBox.width / 2,
    archiveBtnBox.y + archiveBtnBox.height / 2,
  );
  await page.mouse.down();
  await page.mouse.move(
    buildHeadBox.x + buildHeadBox.width / 2,
    buildHeadBox.y + buildHeadBox.height - 4,
    { steps: 10 },
  );
  await expect(page.locator('body')).not.toHaveClass(/is-dragging-heading/);
  await expect(buildSection).not.toHaveClass(/heading-drop-(above|below)/);
  await page.mouse.up();
  expect(await getHeadingTitles()).toEqual(['Discovery', 'Build', 'Launch']);

  // 5. Drag Discovery heading header over Build heading header (lower half -> insert below Build)
  const discHeadBox = (await discoveryHeader.boundingBox())!;

  await page.mouse.move(
    discHeadBox.x + discHeadBox.width / 2,
    discHeadBox.y + discHeadBox.height / 2,
  );
  await page.mouse.down();
  await page.mouse.move(
    buildHeadBox.x + buildHeadBox.width / 2,
    buildHeadBox.y + buildHeadBox.height - 4,
    { steps: 10 },
  );

  // Heading drag must show drop-below indicator on Build and NEVER activate task "Drop here" on Launch
  await expect(page.locator('body')).toHaveClass(/is-dragging-heading/);
  await expect(page.locator('body')).not.toHaveClass(/is-dragging-task/);
  await expect(buildSection).toHaveClass(/heading-drop-below/);
  await expect(launchDropzone).toHaveText('No active tasks under this heading.');
  await expect(launchDropzone).not.toHaveClass(/heading-drop-ready/);

  await page.mouse.up();

  // 5. Verify headings reordered to [Build, Discovery, Launch] and cleanup completed
  await expect(page.locator('body')).not.toHaveClass(/is-dragging-heading/);
  await expect(buildSection).not.toHaveClass(/heading-drop-below/);
  await expect.poll(getHeadingTitles).toEqual(['Build', 'Discovery', 'Launch']);

  // Verify grouped tasks stayed with their heading in original relative order
  expect(await getTasksInSection(headingSections.filter({ hasText: 'Build' }))).toEqual(
    buildOrderBefore,
  );
  expect(await getTasksInSection(headingSections.filter({ hasText: 'Discovery' }))).toEqual(
    discOrderBefore,
  );

  // 6. Reload page and verify heading order + grouped task order persist
  await page.reload();
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');

  // Navigate back to project if reload landed on default view
  if (!(await page.getByTestId('special-view-project').isVisible().catch(() => false))) {
    await page.getByRole('button', { name: /Heading Reorder Project/ }).click();
  }
  await expect(page.getByTestId('special-view-project')).toContainText('Heading Reorder Project');
  await expect(headingSections).toHaveCount(3);
  await expect.poll(getHeadingTitles).toEqual(['Build', 'Discovery', 'Launch']);
  expect(await getTasksInSection(headingSections.filter({ hasText: 'Build' }))).toEqual(
    buildOrderBefore,
  );
  expect(await getTasksInSection(headingSections.filter({ hasText: 'Discovery' }))).toEqual(
    discOrderBefore,
  );

  // 7. Clicking the heading title to rename still works cleanly alongside draggable header
  const launchTitleBtn = headingSections
    .filter({ hasText: 'Launch' })
    .locator('.heading-title-btn');
  await launchTitleBtn.click();
  const launchRenameInput = page.locator('.rename-heading-input');
  await expect(launchRenameInput).toBeVisible();
  await launchRenameInput.fill('Launch Ready');
  await launchRenameInput.press('Enter');
  await expect.poll(getHeadingTitles).toEqual(['Build', 'Discovery', 'Launch Ready']);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});
