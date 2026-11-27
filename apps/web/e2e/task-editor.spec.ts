import { expect, test } from '@playwright/test';

test('desktop spine alignment, 27px pill row, non-stretching floating pickers, auto-save, and TagManagerView', async ({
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

  // Create a long-named project via inline + New List creator so .pill-move-cap is exercised.
  await page.getByTestId('new-list-trigger').click();
  await page.getByTestId('rc-name').fill('Q4 Cross-Functional Platform Launch Initiative');
  await page.getByTestId('rc-save').click();
  await expect(page.getByTestId('special-view-project')).toBeVisible();

  // Navigate to Today and capture two tasks scheduled for Today with deadlines.
  await page.getByTestId('nav-today').click();
  await expect(page.getByTestId('today-view')).toBeVisible();

  // Set capture preset to Today
  await page.getByTestId('schedule-popover-trigger').click();
  await page.getByTestId('schedule-surface').getByRole('button', { name: 'Today' }).click();
  await page.getByTestId('quick-capture-input').fill('Alpha spine task !2026-12-10 ~25m');
  await page.getByTestId('quick-capture-submit').click();

  await page.getByTestId('schedule-popover-trigger').click();
  await page.getByTestId('schedule-surface').getByRole('button', { name: 'Today' }).click();
  await page.getByTestId('quick-capture-input').fill('Beta spine task !2026-12-12');
  await page.getByTestId('quick-capture-submit').click();

  const rows = page.getByTestId('today-flat-list').getByTestId('engine-task-row');
  await expect(rows).toHaveCount(2);

  // 1. Flush-left checkbox spine alignment + outer-rail drag grip to the LEFT of checkbox
  //    AND flush-right deadline flag alignment across rows (v54)
  const alignment = await rows.evaluateAll((els) =>
    els.map((el) => {
      const chk = el.querySelector('button.chk')!.getBoundingClientRect();
      const grip = el.querySelector('.te-drag-grip')!.getBoundingClientRect();
      const dl = el.querySelector('.te-dl-flag')!.getBoundingClientRect();
      return {
        chkLeft: chk.left,
        gripRight: grip.right,
        gripLeft: grip.left,
        dlRight: dl.right,
      };
    }),
  );

  expect(alignment).toHaveLength(2);
  expect(Math.abs(alignment[0]!.chkLeft - alignment[1]!.chkLeft)).toBeLessThanOrEqual(1);
  expect(alignment[0]!.gripLeft).toBeLessThan(alignment[0]!.chkLeft);
  expect(Math.abs(alignment[0]!.dlRight - alignment[1]!.dlRight)).toBeLessThanOrEqual(1);

  // 2. Click first row to expand auto-saving inline TaskEditorCard
  await rows.first().click();
  const card = page.getByTestId('task-editor-card');
  await expect(card).toBeVisible();

  // Zero Done or Discard buttons
  await expect(card.getByRole('button', { name: /^done$/i })).toHaveCount(0);
  await expect(card.getByRole('button', { name: /^discard$/i })).toHaveCount(0);

  // Assign to the long-named project via MovePicker to verify .pill-move-cap + zero wrap
  await card.getByTestId('pill-move').click();
  await expect(page.getByTestId('picker-move')).toBeVisible();
  await page.getByTestId('move-search-input').fill('Q4 Cross-Functional');
  await page.locator('[data-testid^="move-opt-project-"]').first().click();
  await expect(card.getByTestId('pill-move')).toHaveClass(/pill-move-cap/);

  // Live title absorption: type `#launch ` and `~45m `
  const titleInput = card.getByTestId('task-editor-title');
  await titleInput.fill('Alpha spine task #launch ~45m ');
  await expect(card.getByTestId('ed-active-tag-launch')).toBeVisible();
  await expect(card.getByTestId('ed-active-effort')).toContainText('45m');

  // 3. 27px pill row check: every button in whisper-meta-row settles to exact 27px tall and ONE horizontal line (zero orphaned wrap)
  await expect
    .poll(async () => {
      const buttons = await card.getByTestId('whisper-meta-row').evaluate((row) =>
        Array.from(row.querySelectorAll('button')).map((b) => {
          const r = b.getBoundingClientRect();
          return {
            testId: b.dataset.testid ?? '',
            top: r.top,
            height: Math.round(r.height),
          };
        }),
      );
      if (buttons.length < 5) return false;
      const baseTop = buttons[0]!.top;
      return buttons.every(
        (btn) => btn.height === 27 && Math.abs(btn.top - baseTop) <= 2,
      );
    })
    .toBe(true);

  // 4. Opening a floating picker MUST NOT stretch TaskEditorCard height
  const heightBefore = (await card.boundingBox())!.height;
  await card.getByTestId('pill-when').click();
  const whenPicker = page.getByTestId('picker-when');
  await expect(whenPicker).toBeVisible();
  await expect(whenPicker).toHaveAttribute('data-surface-mode', 'popover');
  const heightAfter = (await card.boundingBox())!.height;
  expect(Math.abs(heightAfter - heightBefore)).toBeLessThanOrEqual(1);

  // Esc closes ONLY the picker first, keeping card open
  await page.keyboard.press('Escape');
  await expect(whenPicker).toBeHidden();
  await expect(card).toBeVisible();

  // Typing title edit + clicking outside flushes immediately and closes card
  await titleInput.fill('Alpha auto-saved title');
  await page.getByTestId('today-status-strip').click();
  await expect(card).toBeHidden();
  await expect(page.getByTestId('today-flat-list')).toContainText('Alpha auto-saved title');

  // 5. Sidebar Manage Tags opens full-sheet TagManagerView with ← Back
  await page.getByTestId('manage-tags-trigger').click();
  await expect(page.getByTestId('tag-manager-view')).toBeVisible();
  await expect(page.getByTestId('tag-manager-list')).toContainText('#launch');
  await page.getByTestId('tag-manager-back').click();
  await expect(page.getByTestId('tag-manager-view')).toBeHidden();
  await expect(page.getByTestId('today-view')).toBeVisible();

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
