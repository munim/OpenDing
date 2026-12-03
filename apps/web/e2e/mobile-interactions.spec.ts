import { expect, test, type Locator, type Page } from '@playwright/test';

async function assertZeroOverflow(page: Page, contextLabel: string): Promise<void> {
  const metrics = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(
    metrics.scrollWidth,
    `Horizontal overflow detected in ${contextLabel}: scrollWidth=${metrics.scrollWidth} > innerWidth=${metrics.innerWidth}`,
  ).toBeLessThanOrEqual(metrics.innerWidth);
}

async function swipeRow(locator: Locator, deltaX: number, deltaY = 2): Promise<void> {
  const box = await locator.boundingBox();
  if (!box) throw new Error('Target row has no bounding box');
  const startX = deltaX > 0 ? box.x + 40 : box.x + box.width - 40;
  const startY = box.y + box.height / 2;
  const endX = startX + deltaX;
  const endY = startY + deltaY;

  await locator.evaluate(
    (el, pts) => {
      const wrap = el.querySelector('.mob-row-wrap') ?? el;
      wrap.dispatchEvent(
        new PointerEvent('pointerdown', {
          bubbles: true,
          cancelable: true,
          pointerId: 11,
          pointerType: 'touch',
          clientX: pts.startX,
          clientY: pts.startY,
        }),
      );
      window.dispatchEvent(
        new PointerEvent('pointermove', {
          bubbles: true,
          cancelable: true,
          pointerId: 11,
          pointerType: 'touch',
          clientX: pts.startX + (pts.endX - pts.startX) * 0.5,
          clientY: pts.startY + (pts.endY - pts.startY) * 0.5,
        }),
      );
      window.dispatchEvent(
        new PointerEvent('pointermove', {
          bubbles: true,
          cancelable: true,
          pointerId: 11,
          pointerType: 'touch',
          clientX: pts.endX,
          clientY: pts.endY,
        }),
      );
      window.dispatchEvent(
        new PointerEvent('pointerup', {
          bubbles: true,
          cancelable: true,
          pointerId: 11,
          pointerType: 'touch',
          clientX: pts.endX,
          clientY: pts.endY,
        }),
      );
    },
    { startX, startY, endX, endY },
  );
}

test.describe('M1-11 Mobile Task Ergonomics & Touch Interactions', () => {
  test('verifies Quick Entry + Next (preserving typed text), 1-tap inline editor, bottom-sheet pickers, 2-stage swipes, long-press Evening drag, Upcoming 7-day strip, Mobile Search sheet, Select Multiple batch dock, and zero overflow at 390x844', async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'phone', 'Mobile touch 390x844 verification only');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
    await assertZeroOverflow(page, 'Today initial');

    // 1. Mobile Quick Entry (v49): QuickEntry in mode="mobile-sheet", 34px single-row pills, 40px + Next & Save, sub-picker preserves typed text
    await page.getByTestId('mtab-add').click();
    const qeCard = page.getByTestId('qe-card');
    await expect(qeCard).toBeVisible();
    await expect(qeCard).toHaveAttribute('data-qe-mode', 'mobile-sheet');
    await assertZeroOverflow(page, 'Mobile Quick Entry sheet');

    const qeMetrics = await page.evaluate(() => {
      const pillBar = document.querySelector<HTMLElement>('[data-testid="qe-pill-bar"]');
      const whenPill = document.querySelector<HTMLElement>('[data-testid="qe-when-pill"]');
      const nextBtn = document.querySelector<HTMLElement>('[data-testid="qe-save-next"]');
      const saveBtn = document.querySelector<HTMLElement>('[data-testid="mob-quick-entry-submit"]');
      return {
        pillBarFlexWrap: pillBar ? getComputedStyle(pillBar).flexWrap : '',
        whenPillHeight: whenPill ? Math.round(whenPill.getBoundingClientRect().height) : 0,
        nextBtnHeight: nextBtn ? Math.round(nextBtn.getBoundingClientRect().height) : 0,
        saveBtnHeight: saveBtn ? Math.round(saveBtn.getBoundingClientRect().height) : 0,
      };
    });
    expect(qeMetrics.pillBarFlexWrap).toBe('nowrap');
    expect(qeMetrics.whenPillHeight).toBeGreaterThanOrEqual(34);
    expect(qeMetrics.nextBtnHeight).toBeGreaterThanOrEqual(40);
    expect(qeMetrics.saveBtnHeight).toBeGreaterThanOrEqual(40);

    // Type title -> open slide-over When sub-picker -> select Today -> typed text preserved!
    const qeInput = page.getByTestId('mob-quick-entry-input');
    await qeInput.fill('Alpha touch task');
    await page.getByTestId('qe-when-pill').click();
    const qeWhenPop = page.getByTestId('qe-pop-when');
    await expect(qeWhenPop).toBeVisible();
    await expect(qeWhenPop).toHaveAttribute('data-surface-mode', 'sheet');
    await assertZeroOverflow(page, 'Quick Entry When sub-picker');

    // Verify 42px quick buttons & 38px calendar cells inside bottom sheet
    const qePickerSizes = await qeWhenPop.evaluate((el) => {
      const btn = el.querySelector<HTMLElement>('[data-testid="qe-when-today"]');
      const cal = el.querySelector<HTMLElement>('.mini-cal-day');
      return {
        btnH: btn ? Math.round(btn.getBoundingClientRect().height) : 0,
        calH: cal ? Math.round(cal.getBoundingClientRect().height) : 0,
      };
    });
    expect(qePickerSizes.btnH).toBeGreaterThanOrEqual(42);
    expect(qePickerSizes.calH).toBeGreaterThanOrEqual(38);

    await page.getByTestId('qe-when-today').click();
    await expect(qeWhenPop).toBeHidden();
    await expect(qeCard).toBeVisible();
    await expect(qeInput).toHaveValue('Alpha touch task');

    // Rapid capture with + Next
    await page.getByTestId('qe-save-next').click();
    await expect(page.getByTestId('qe-session-chip')).toContainText('1 captured');
    await expect(qeInput).toHaveValue('');

    // Capture 3 more Today tasks + 1 Tomorrow task for Upcoming strip
    await qeInput.fill('Beta swipe evening today');
    await page.getByTestId('qe-save-next').click();
    await expect(page.getByTestId('qe-session-chip')).toContainText('2 captured');

    await qeInput.fill('Gamma swipe log today');
    await page.getByTestId('qe-save-next').click();
    await expect(page.getByTestId('qe-session-chip')).toContainText('3 captured');

    await qeInput.fill('Delta longpress drag today');
    await page.getByTestId('qe-save-next').click();
    await expect(page.getByTestId('qe-session-chip')).toContainText('4 captured');

    await qeInput.fill('Upcoming strip target');
    await page.getByTestId('qe-when-pill').click();
    await page.getByTestId('qe-when-tomorrow').click();
    await page.getByTestId('mob-quick-entry-submit').click();
    await expect(qeCard).toBeHidden();

    // 2. Mobile Task Row ergonomics (21x21 checkbox, 15px title, zero drag grips) + 1-tap open inline editor
    const alphaRow = page.getByTestId('engine-task-row').filter({ hasText: 'Alpha touch task' });
    await expect(alphaRow).toBeVisible();
    const rowMetrics = await alphaRow.evaluate((el) => {
      const chk = el.querySelector<HTMLElement>('button.chk');
      const title = el.querySelector<HTMLElement>('.mob-title');
      return {
        chkW: chk ? Math.round(chk.getBoundingClientRect().width) : 0,
        chkH: chk ? Math.round(chk.getBoundingClientRect().height) : 0,
        titleFontSize: title ? parseFloat(getComputedStyle(title).fontSize) : 0,
        dragGrips: el.querySelectorAll('.te-drag-grip').length,
      };
    });
    expect(rowMetrics.chkW).toBe(21);
    expect(rowMetrics.chkH).toBe(21);
    expect(rowMetrics.titleFontSize).toBe(15);
    expect(rowMetrics.dragGrips).toBe(0);

    // 1st tap selects/highlights row without opening; 2nd tap opens calm full-width inline editor & auto-hides tabbar
    await alphaRow.locator('.mob-title').click();
    await expect(alphaRow).toHaveAttribute('data-focused', 'true');
    const editor = page.getByTestId('inline-task-editor');
    await expect(editor).toHaveCount(0);

    await alphaRow.locator('.mob-title').click();
    await expect(editor).toBeVisible();
    await expect(page.getByTestId('mobile-tabbar')).toBeHidden();
    await assertZeroOverflow(page, 'Mobile inline editor');

    // Verify >= 34px metadata pills inside editor
    const whenPillBox = await page.getByTestId('mob-pill-when').boundingBox();
    expect(whenPillBox).not.toBeNull();
    expect(whenPillBox!.height).toBeGreaterThanOrEqual(34);

    // Open When bottom-sheet picker (v48): 42px presets, 38px calendar cells
    await page.getByTestId('mob-pill-when').click();
    const whenPicker = page.getByTestId('picker-when');
    await expect(whenPicker).toBeVisible();
    await expect(whenPicker).toHaveAttribute('data-surface-mode', 'sheet');
    await assertZeroOverflow(page, 'Editor When bottom sheet');
    const editorPickerSizes = await whenPicker.evaluate((el) => {
      const preset = el.querySelector<HTMLElement>('[data-testid="when-preset-today"]');
      const cell = el.querySelector<HTMLElement>('.mc-day');
      return {
        presetH: preset ? Math.round(preset.getBoundingClientRect().height) : 0,
        cellH: cell ? Math.round(cell.getBoundingClientRect().height) : 0,
      };
    });
    expect(editorPickerSizes.presetH).toBeGreaterThanOrEqual(42);
    expect(editorPickerSizes.cellH).toBeGreaterThanOrEqual(38);
    await page.keyboard.press('Escape');
    await expect(whenPicker).toBeHidden();

    // Open Deadline bottom-sheet picker (v48): 42px presets, 38px calendar cells, zero overflow
    await page.getByTestId('mob-pill-deadline').click();
    const deadlinePicker = page.getByTestId('picker-deadline');
    await expect(deadlinePicker).toBeVisible();
    await expect(deadlinePicker).toHaveAttribute('data-surface-mode', 'sheet');
    await assertZeroOverflow(page, 'Editor Deadline bottom sheet');
    const deadlineSizes = await deadlinePicker.evaluate((el) => {
      const preset = el.querySelector<HTMLElement>('[data-testid="deadline-preset-today"]');
      const cell = el.querySelector<HTMLElement>('.mc-day');
      return {
        presetH: preset ? Math.round(preset.getBoundingClientRect().height) : 0,
        cellH: cell ? Math.round(cell.getBoundingClientRect().height) : 0,
      };
    });
    expect(deadlineSizes.presetH).toBeGreaterThanOrEqual(42);
    expect(deadlineSizes.cellH).toBeGreaterThanOrEqual(38);
    await page.keyboard.press('Escape');
    await expect(deadlinePicker).toBeHidden();

    // Open Move bottom-sheet picker (44px rows, zero overflow)
    await page.getByTestId('mob-pill-move').click();
    const movePicker = page.getByTestId('picker-move');
    await expect(movePicker).toBeVisible();
    await expect(movePicker).toHaveAttribute('data-surface-mode', 'sheet');
    await assertZeroOverflow(page, 'Editor Move bottom sheet');
    const moveRowH = await movePicker.evaluate((el) => {
      const row = el.querySelector<HTMLElement>('.move-opt');
      return row ? Math.round(row.getBoundingClientRect().height) : 0;
    });
    expect(moveRowH).toBeGreaterThanOrEqual(44);
    await page.keyboard.press('Escape');
    await expect(movePicker).toBeHidden();

    // Open Tags bottom-sheet picker (create tag + zero overflow)
    await page.getByTestId('mob-pill-tags').click();
    const tagPicker = page.getByTestId('picker-tags');
    await expect(tagPicker).toBeVisible();
    await expect(tagPicker).toHaveAttribute('data-surface-mode', 'sheet');
    await assertZeroOverflow(page, 'Editor Tags bottom sheet');
    await page.getByTestId('tag-picker-search').fill('touchqa');
    await page.getByTestId('tag-picker-create').click();
    await page.keyboard.press('Escape');
    await expect(tagPicker).toBeHidden();

    // Open Effort bottom-sheet picker (zero overflow & no inner clipping)
    await page.getByTestId('mob-pill-effort').click();
    const effortPicker = page.getByTestId('picker-effort');
    await expect(effortPicker).toBeVisible();
    await expect(effortPicker).toHaveAttribute('data-surface-mode', 'sheet');
    await assertZeroOverflow(page, 'Editor Effort bottom sheet');
    const effortMetrics = await effortPicker.evaluate((el) => {
      const seg = el.querySelector<HTMLElement>('.effort-seg');
      const btns = Array.from(el.querySelectorAll<HTMLElement>('.seg-btn'));
      const maxBtnRight = btns.reduce((max, b) => Math.max(max, b.getBoundingClientRect().right), 0);
      const minBtnH = btns.reduce((min, b) => Math.min(min, Math.round(b.getBoundingClientRect().height)), 999);
      return {
        sheetScrollW: el.scrollWidth,
        sheetClientW: el.clientWidth,
        segScrollW: seg ? seg.scrollWidth : 0,
        segClientW: seg ? seg.clientWidth : 0,
        maxBtnRight: Math.round(maxBtnRight),
        minBtnH,
      };
    });
    expect(effortMetrics.minBtnH).toBeGreaterThanOrEqual(42);
    expect(
      effortMetrics.sheetScrollW,
      `Effort sheet internal overflow: ${effortMetrics.sheetScrollW} > ${effortMetrics.sheetClientW}`,
    ).toBeLessThanOrEqual(effortMetrics.sheetClientW);
    expect(
      effortMetrics.segScrollW,
      `Effort seg grid overflow: ${effortMetrics.segScrollW} > ${effortMetrics.segClientW}`,
    ).toBeLessThanOrEqual(effortMetrics.segClientW);
    expect(
      effortMetrics.maxBtnRight,
      `Effort button clipped beyond viewport: right=${effortMetrics.maxBtnRight} > 390`,
    ).toBeLessThanOrEqual(390);
    await page.keyboard.press('Escape');
    await expect(effortPicker).toBeHidden();

    // Open Repeat & Reminder bottom-sheet picker (zero overflow)
    await page.getByTestId('mob-pill-repeat').click();
    const repeatPicker = page.getByTestId('picker-repeat-reminder');
    await expect(repeatPicker).toBeVisible();
    await expect(repeatPicker).toHaveAttribute('data-surface-mode', 'sheet');
    await assertZeroOverflow(page, 'Editor Repeat & Reminder bottom sheet');
    await page.keyboard.press('Escape');
    await expect(repeatPicker).toBeHidden();

    // Open ••• Task Actions bottom sheet
    await page.getByTestId('mob-task-actions-trigger').click();
    const actionsSheet = page.getByTestId('mob-task-actions-sheet');
    await expect(actionsSheet).toBeVisible();
    await assertZeroOverflow(page, 'Task Actions bottom sheet');
    await page.keyboard.press('Escape');
    await expect(actionsSheet).toBeHidden();

    // Close editor -> tabbar restores
    await page.getByTestId('inline-task-editor-done').click();
    await expect(page.getByTestId('mobile-tabbar')).toBeVisible();

    // 3. Vertical-scroll yield (|dy| > |dx| * 0.8) + 2-Stage Horizontal Swipes (v44)
    const gammaRow = page.getByTestId('engine-task-row').filter({ hasText: 'Gamma swipe log' });
    await swipeRow(gammaRow, 12, 40);
    await expect(page.getByTestId('swipe-when-strip')).toHaveCount(0);
    await expect(gammaRow).not.toHaveClass(/completed/);

    // Short swipe right -> reveals SwipeWhenStrip inline below row
    await swipeRow(gammaRow, 74);
    const swipeStrip = page.getByTestId('swipe-when-strip');
    await expect(swipeStrip).toBeVisible();
    await assertZeroOverflow(page, 'SwipeWhenStrip open');
    await page.getByTestId('swipe-when-close').click();
    await expect(swipeStrip).toBeHidden();

    // Deep swipe right -> instant Move to This Evening + Toast
    const betaRow = page.getByTestId('engine-task-row').filter({ hasText: 'Beta swipe evening' });
    await swipeRow(betaRow, 134);
    await expect(page.getByTestId('toast')).toContainText('This Evening');
    await expect(
      page.getByTestId('this-evening-section').getByTestId('engine-task-row').filter({
        hasText: 'Beta swipe evening',
      }),
    ).toBeVisible();

    // Short swipe left -> Complete (immediately logs to Logbook in default immediate mode)
    await swipeRow(alphaRow, -76);
    await expect(page.getByTestId('toast')).toContainText('Completed');
    await expect(alphaRow).toHaveCount(0);

    // Deep swipe left -> Complete & Log
    await swipeRow(gammaRow, -136);
    await expect(page.getByTestId('toast')).toContainText('Completed & logged');
    await expect(
      page.getByTestId('engine-task-row').filter({ hasText: 'Gamma swipe log' }),
    ).toHaveCount(0);

    // 4. Long-press drag (350ms hold) lifts .touch-drag-ghost and drops onto This Evening
    const deltaRow = page.getByTestId('engine-task-row').filter({ hasText: 'Delta longpress drag' });
    const deltaBox = await deltaRow.boundingBox();
    const eveningBox = await page.getByTestId('this-evening-section').boundingBox();
    expect(deltaBox).not.toBeNull();
    expect(eveningBox).not.toBeNull();

    await deltaRow.evaluate(
      (el, coords) => {
        const wrap = el.querySelector('.mob-row-wrap') ?? el;
        wrap.dispatchEvent(
          new PointerEvent('pointerdown', {
            bubbles: true,
            cancelable: true,
            pointerId: 21,
            pointerType: 'touch',
            clientX: coords.x,
            clientY: coords.y,
          }),
        );
      },
      { x: deltaBox!.x + 120, y: deltaBox!.y + deltaBox!.height / 2 },
    );
    await page.waitForTimeout(380);
    await expect(page.getByTestId('touch-drag-ghost')).toBeVisible();

    await page.evaluate(
      (coords) => {
        window.dispatchEvent(
          new PointerEvent('pointermove', {
            bubbles: true,
            cancelable: true,
            pointerId: 21,
            pointerType: 'touch',
            clientX: coords.x,
            clientY: coords.y,
          }),
        );
      },
      { x: eveningBox!.x + 120, y: eveningBox!.y + 24 },
    );
    await expect(page.getByTestId('magic-drop-line')).toBeVisible();

    await page.evaluate(
      (coords) => {
        window.dispatchEvent(
          new PointerEvent('pointerup', {
            bubbles: true,
            cancelable: true,
            pointerId: 21,
            pointerType: 'touch',
            clientX: coords.x,
            clientY: coords.y,
          }),
        );
      },
      { x: eveningBox!.x + 120, y: eveningBox!.y + 24 },
    );
    await expect(page.getByTestId('touch-drag-ghost')).toHaveCount(0);
    await expect(
      page.getByTestId('this-evening-section').getByTestId('engine-task-row').filter({
        hasText: 'Delta longpress drag',
      }),
    ).toBeVisible();

    // 5. Select Multiple Tasks mode (v52) & MobileBatchDock above MobileTabBar
    await page.getByTestId('mob-more-btn').click();
    await assertZeroOverflow(page, 'Mobile View Options sheet');
    await page.getByTestId('mopt-select-mode').click();
    await expect(page.locator('body')).toHaveClass(/mob-select-mode/);
    await expect(page.getByTestId('mobile-select-banner')).toBeVisible();
    const batchDock = page.getByTestId('mobile-batch-dock');
    await expect(batchDock).toBeVisible();
    await assertZeroOverflow(page, 'Select Multiple mode');

    // Batch dock sits cleanly above MobileTabBar
    const dockBox = await batchDock.boundingBox();
    const tabbarBox = await page.getByTestId('mobile-tabbar').boundingBox();
    expect(dockBox).not.toBeNull();
    expect(tabbarBox).not.toBeNull();
    expect(dockBox!.y + dockBox!.height).toBeLessThanOrEqual(tabbarBox!.y);

    // Select Beta row, verify Batch When & Move sheets have zero overflow, then batch complete it
    await page
      .getByTestId('engine-task-row')
      .filter({ hasText: 'Beta swipe evening' })
      .locator('.mob-title')
      .click();
    await expect(page.getByTestId('mob-select-count')).toContainText('1 selected');

    await page.getByTestId('batch-btn-when').click();
    await expect(page.getByTestId('picker-when')).toBeVisible();
    await assertZeroOverflow(page, 'BatchDock When bottom sheet');
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('picker-when')).toBeHidden();

    await page.getByTestId('batch-btn-move').click();
    await expect(page.getByTestId('picker-move')).toBeVisible();
    await assertZeroOverflow(page, 'BatchDock Move bottom sheet');
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('picker-move')).toBeHidden();

    await page.getByTestId('batch-btn-complete').click();
    await expect(page.locator('body')).not.toHaveClass(/mob-select-mode/);
    await expect(
      page.getByTestId('engine-task-row').filter({ hasText: 'Beta swipe evening' }),
    ).toHaveCount(0);

    // 6. 7-Day Upcoming Quick-Jump Strip (v51)
    await page.getByTestId('mtab-upcoming').click();
    await expect(page.getByTestId('mobile-upcoming-strip')).toBeVisible();
    await expect(page.getByTestId('mob-up-dot-1')).toBeVisible();
    await page.getByTestId('mob-up-pill-1').click();
    await expect(page.getByTestId('mob-up-pill-1')).toHaveClass(/is-active/);
    await assertZeroOverflow(page, 'Upcoming view with 7-day strip');

    // 7. Mobile Search Sheet (v50): zero kbd badges, 34px scope chips, 44px result rows
    await page.getByTestId('mob-search-btn').click();
    const searchSheet = page.getByTestId('mobile-search-sheet');
    await expect(searchSheet).toBeVisible();
    await expect(searchSheet).toHaveAttribute('data-surface-mode', 'sheet');
    await assertZeroOverflow(page, 'Mobile Search sheet');

    const searchMetrics = await searchSheet.evaluate((el) => {
      const chip = el.querySelector<HTMLElement>('[data-testid="mob-scope-all"]');
      const row = el.querySelector<HTMLElement>('[data-testid="mob-search-result"]');
      return {
        kbdCount: el.querySelectorAll('kbd').length,
        chipH: chip ? Math.round(chip.getBoundingClientRect().height) : 0,
        rowH: row ? Math.round(row.getBoundingClientRect().height) : 0,
      };
    });
    expect(searchMetrics.kbdCount).toBe(0);
    expect(searchMetrics.chipH).toBeGreaterThanOrEqual(34);
    expect(searchMetrics.rowH).toBeGreaterThanOrEqual(44);

    await page.getByTestId('mob-scope-todos').click();
    await page.getByTestId('mob-search-input').fill('Upcoming strip target');
    await expect(
      searchSheet.getByTestId('mob-search-result').filter({ hasText: 'Upcoming strip target' }),
    ).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(searchSheet).toBeHidden();

    // 8. Zero horizontal overflow across Lists drawer, Inbox, Anytime, Someday, Logbook, Trash
    await page.getByTestId('mtab-inbox').click();
    await assertZeroOverflow(page, 'Inbox view');

    for (const drawerNav of [
      'drawer-nav-anytime',
      'drawer-nav-someday',
      'drawer-nav-logbook',
      'drawer-nav-trash',
    ]) {
      await page.getByTestId('mtab-lists').click();
      await expect(page.getByTestId('mobile-lists-drawer')).toBeVisible();
      await assertZeroOverflow(page, `Lists drawer before ${drawerNav}`);
      await page.getByTestId(drawerNav).click();
      await assertZeroOverflow(page, drawerNav);
    }

    // Project view, Area view, and Global Tag view zero overflow at 390x844
    await page.getByTestId('mtab-lists').click();
    await page.getByTestId('drawer-new-list-trigger').click();
    await assertZeroOverflow(page, 'Drawer inline list creator');
    await page.getByTestId('rc-name').fill('Mobile QA Project');
    await page.getByTestId('rc-save').click();
    await expect(page.getByTestId('mob-proj-status-strip')).toBeVisible();
    await expect(page.getByTestId('mob-proj-notes-wrap')).toBeVisible();
    await assertZeroOverflow(page, 'Project view');

    await page.getByTestId('mtab-lists').click();
    await page.getByTestId('drawer-new-list-trigger').click();
    await page.getByTestId('rc-tab-area').click();
    await page.getByTestId('rc-name').fill('Mobile QA Area');
    await page.getByTestId('rc-save').click();
    await assertZeroOverflow(page, 'Area view');

    await page.getByTestId('mob-search-btn').click();
    await page.getByTestId('mob-scope-tags').click();
    await page
      .getByTestId('mobile-search-sheet')
      .getByTestId('mob-search-result')
      .filter({ hasText: '#touchqa' })
      .click();
    await assertZeroOverflow(page, 'Global Tag view');

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
});
