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

  // 2. Single-click selects first row without expanding; double-click expands auto-saving inline TaskEditorCard
  await rows.first().click();
  await expect(rows.first()).toHaveAttribute('data-selected', 'true');
  const card = page.getByTestId('task-editor-card');
  await expect(card).toHaveCount(0);

  await rows.first().dblclick();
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

test('layered outside-click dismisses open floating picker without closing TaskEditorCard', async ({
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

  await page.getByTestId('nav-today').click();
  await page.getByTestId('schedule-popover-trigger').click();
  await page.getByTestId('schedule-surface').getByRole('button', { name: 'Today' }).click();
  await page.getByTestId('quick-capture-input').fill('Layered dismiss task !2026-12-10');
  await page.getByTestId('quick-capture-submit').click();

  const row = page.getByTestId('today-flat-list').getByTestId('engine-task-row').first();
  await row.dblclick();
  const card = page.getByTestId('task-editor-card');
  await expect(card).toBeVisible();

  await card.getByTestId('pill-deadline').click();
  const deadlinePicker = page.getByTestId('picker-deadline');
  await expect(deadlinePicker).toBeVisible();

  // First outside click must dismiss ONLY DeadlinePicker, keeping TaskEditorCard open
  await page.getByTestId('today-status-strip').click();
  await expect(deadlinePicker).toBeHidden();
  await expect(card).toBeVisible();

  // Second outside click with no surface open closes TaskEditorCard
  await page.getByTestId('today-status-strip').click();
  await expect(card).toBeHidden();

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});

test('multi-tag URL absorption, When/Deadline independence, all floating pickers non-stretching, and TagManagerView CRUD', async ({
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

  // Navigate to Today and capture two tasks with deadlines
  await page.getByTestId('nav-today').click();
  await expect(page.getByTestId('today-view')).toBeVisible();

  await page.getByTestId('schedule-popover-trigger').click();
  await page.getByTestId('schedule-surface').getByRole('button', { name: 'Today' }).click();
  await page.getByTestId('quick-capture-input').fill('Task A !2026-12-10');
  await page.getByTestId('quick-capture-submit').click();

  await page.getByTestId('schedule-popover-trigger').click();
  await page.getByTestId('schedule-surface').getByRole('button', { name: 'Today' }).click();
  await page.getByTestId('quick-capture-input').fill('Task B !2026-12-12');
  await page.getByTestId('quick-capture-submit').click();

  const rows = page.getByTestId('today-flat-list').getByTestId('engine-task-row');
  await expect(rows).toHaveCount(2);

  // Open Task A and verify multi-tag live absorption + URL #anchor safety
  await rows.filter({ hasText: 'Task A' }).dblclick();
  const card = page.getByTestId('task-editor-card');
  await expect(card).toBeVisible();

  const titleInput = card.getByTestId('task-editor-title');
  await titleInput.fill('Review https://docs.rs/opending#api #alpha #beta ~30m ');
  await expect(card.getByTestId('ed-active-tag-alpha')).toBeVisible();
  await expect(card.getByTestId('ed-active-tag-beta')).toBeVisible();
  await expect(card.getByTestId('ed-active-effort')).toContainText('30m');
  expect((await titleInput.inputValue()).trim()).toBe('Review https://docs.rs/opending#api');

  // Verify ALL floating pickers open as popovers without stretching card height
  const baseHeight = (await card.boundingBox())!.height;

  for (const [triggerId, pickerId] of [
    ['pill-deadline', 'picker-deadline'],
    ['pill-move', 'picker-move'],
    ['ghost-btn-tags', 'picker-tags'],
    ['ed-active-effort', 'picker-effort'],
    ['ghost-btn-repeat', 'picker-repeat-reminder'],
  ] as const) {
    await card.getByTestId(triggerId).click();
    const picker = page.getByTestId(pickerId);
    await expect(picker).toBeVisible();
    await expect(picker).toHaveAttribute('data-surface-mode', 'popover');
    expect(Math.abs((await card.boundingBox())!.height - baseHeight)).toBeLessThanOrEqual(1);
    await page.keyboard.press('Escape');
    await expect(picker).toBeHidden();
    await expect(card).toBeVisible();
  }

  // Clearing Deadline preserves When (Today active blue)
  await card.getByTestId('pill-deadline').click();
  await page.getByTestId('deadline-clear-btn').click();
  await expect(card.getByTestId('pill-when')).toHaveClass(/is-today-blue/);
  await expect(card.getByTestId('pill-deadline')).toHaveClass(/te-ghost-btn/);

  // Outside click with no picker open flushes and closes card
  await page.getByTestId('today-status-strip').click();
  await expect(card).toBeHidden();

  // Open Task B and clear When -> moves to Anytime while preserving its Deadline
  await rows.filter({ hasText: 'Task B' }).dblclick();
  await expect(card).toBeVisible();
  await card.getByTestId('pill-when').click();
  await page.getByTestId('when-clear-btn').click();
  await expect(rows).toHaveCount(1);

  await page.getByTestId('nav-anytime').click();
  const anytimeRow = page
    .getByTestId('anytime-view')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Task B' });
  await expect(anytimeRow).toBeVisible();
  await expect(anytimeRow.locator('.te-dl-flag')).toBeVisible();

  // TagManagerView CRUD: nested tag with ⌥1, cycle guard, and non-destructive delete
  await page.getByTestId('manage-tags-trigger').click();
  await expect(page.getByTestId('tag-manager-view')).toBeVisible();
  const alphaRow = page.locator('[data-testid^="tag-mgr-row-"]').filter({ hasText: '#alpha' });
  const betaRow = page.locator('[data-testid^="tag-mgr-row-"]').filter({ hasText: '#beta' });
  await expect(alphaRow).toBeVisible();
  await expect(betaRow).toBeVisible();

  const alphaId = (await alphaRow.getAttribute('data-testid'))!.replace('tag-mgr-row-', '');
  const betaId = (await betaRow.getAttribute('data-testid'))!.replace('tag-mgr-row-', '');

  await page.getByTestId('tag-manager-new-name').fill('subalpha');
  await page.getByTestId('tag-manager-new-parent').selectOption(alphaId);
  await page.getByTestId('tag-manager-new-slot').selectOption('1');
  await page.getByTestId('tag-manager-create-submit').click();

  const subAlphaRow = page
    .locator('[data-testid^="tag-mgr-row-"]')
    .filter({ hasText: '#subalpha' });
  await expect(subAlphaRow).toHaveAttribute('data-depth', '1');
  const subAlphaId = (await subAlphaRow.getAttribute('data-testid'))!.replace('tag-mgr-row-', '');

  // Cycle guard: editing #alpha must exclude self and descendant #subalpha from parent options
  await page.getByTestId(`tag-mgr-rename-${alphaId}`).click();
  const parentOptions = await page
    .getByTestId(`tag-mgr-parent-select-${alphaId}`)
    .locator('option')
    .evaluateAll((opts) => opts.map((o) => (o as HTMLOptionElement).value));
  expect(parentOptions).not.toContain(alphaId);
  expect(parentOptions).not.toContain(subAlphaId);
  expect(parentOptions).toContain(betaId);
  await page.getByTestId(`tag-mgr-rename-input-${alphaId}`).press('Escape');

  // Non-destructive delete of #beta preserves Task A in Today
  await page.getByTestId(`tag-mgr-delete-${betaId}`).click();
  await expect(page.getByTestId(`tag-mgr-row-${betaId}`)).toHaveCount(0);

  await page.getByTestId('tag-manager-back').click();
  await page.getByTestId('nav-today').click();
  const taskARow = page
    .getByTestId('today-flat-list')
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Review https://docs.rs/opending#api' });
  await expect(taskARow).toBeVisible();
  await expect(taskARow.getByTestId('row-tag-alpha')).toBeVisible();
  await expect(taskARow.getByTestId('row-tag-beta')).toHaveCount(0);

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

test('carried-over age pill, distinct red past-deadline badge, and completion clearing overdue styling', async ({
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

  const dates = await page.evaluate(() => {
    const offsetIso = (deltaDays: number): string => {
      const d = new Date();
      d.setHours(12, 0, 0, 0);
      d.setDate(d.getDate() + deltaDays);
      const y = String(d.getFullYear()).padStart(4, '0');
      const m = String(d.getMonth() + 1).padStart(2, '0');
      const day = String(d.getDate()).padStart(2, '0');
      return `${y}-${m}-${day}`;
    };
    return {
      yesterday: offsetIso(-1),
      twoDaysAgo: offsetIso(-2),
      threeDaysAgo: offsetIso(-3),
      inFiveDays: offsetIso(5),
    };
  });

  await page.getByTestId('nav-today').click();
  await expect(page.getByTestId('today-view')).toBeVisible();

  await page.getByTestId('schedule-popover-trigger').click();
  await page.getByTestId('schedule-surface').getByRole('button', { name: 'Today' }).click();
  await page.getByTestId('quick-capture-input').fill('Carry over yesterday task');
  await page.getByTestId('quick-capture-submit').click();

  await page.getByTestId('schedule-popover-trigger').click();
  await page.getByTestId('schedule-surface').getByRole('button', { name: 'Today' }).click();
  await page.getByTestId('quick-capture-input').fill('Carry over missed deadline task');
  await page.getByTestId('quick-capture-submit').click();

  const todayRows = page.getByTestId('today-flat-list').getByTestId('engine-task-row');
  await expect(todayRows).toHaveCount(2);

  // Task 1: carried over from yesterday with a future deadline -> Yesterday pill + neutral deadline
  const yesterdayRow = todayRows.filter({ hasText: 'Carry over yesterday task' });
  await yesterdayRow.dblclick();
  const card = page.getByTestId('task-editor-card');
  await expect(card).toBeVisible();

  await card.getByTestId('pill-when').click();
  await page.getByTestId('when-nl-input').fill(dates.yesterday);
  await page.getByTestId('when-nl-input').press('Enter');
  await expect(page.getByTestId('picker-when')).toBeHidden();

  await card.getByTestId('pill-deadline').click();
  await page.getByTestId('deadline-nl-input').fill(dates.inFiveDays);
  await page.getByTestId('deadline-nl-input').press('Enter');
  await expect(page.getByTestId('picker-deadline')).toBeHidden();

  await page.getByTestId('today-status-strip').click();
  await expect(card).toBeHidden();

  await expect(yesterdayRow).toHaveClass(/is-overdue/);
  await expect(yesterdayRow).toHaveAttribute('data-overdue', 'true');
  await expect(yesterdayRow).toHaveAttribute('data-carried-over', 'true');
  await expect(yesterdayRow.locator('[data-testid^="row-overdue-age-"]')).toHaveText('Yesterday');
  const futureDlBadge = yesterdayRow.locator('[data-testid^="row-deadline-"]');
  await expect(futureDlBadge).toBeVisible();
  await expect(futureDlBadge).not.toHaveClass(/is-overdue/);

  // Task 2: carried over 3 days ago with a past deadline 2 days ago -> 3d overdue pill + distinct red deadline badge
  const missedRow = todayRows.filter({ hasText: 'Carry over missed deadline task' });
  await missedRow.dblclick();
  await expect(card).toBeVisible();

  await card.getByTestId('pill-when').click();
  await page.getByTestId('when-nl-input').fill(dates.threeDaysAgo);
  await page.getByTestId('when-nl-input').press('Enter');
  await expect(page.getByTestId('picker-when')).toBeHidden();

  await card.getByTestId('pill-deadline').click();
  await page.getByTestId('deadline-nl-input').fill(dates.twoDaysAgo);
  await page.getByTestId('deadline-nl-input').press('Enter');
  await expect(page.getByTestId('picker-deadline')).toBeHidden();

  await page.getByTestId('today-status-strip').click();
  await expect(card).toBeHidden();

  await expect(missedRow).toHaveClass(/is-overdue/);
  await expect(missedRow).toHaveAttribute('data-overdue', 'true');
  await expect(missedRow).toHaveAttribute('data-carried-over', 'true');
  await expect(missedRow.locator('[data-testid^="row-overdue-age-"]')).toHaveText('3d overdue');
  const pastDlBadge = missedRow.locator('[data-testid^="row-deadline-"]');
  await expect(pastDlBadge).toBeVisible();
  await expect(pastDlBadge).toHaveClass(/is-overdue/);

  // Distinct color between neutral future deadline badge and red past-deadline badge
  const [futureDlColor, pastDlColor] = await Promise.all([
    futureDlBadge.evaluate((el) => getComputedStyle(el).color),
    pastDlBadge.evaluate((el) => getComputedStyle(el).color),
  ]);
  expect(pastDlColor).not.toBe(futureDlColor);

  // Completing the overdue task immediately logs it to Logbook and clears overdue styling
  await missedRow.locator('button.chk').click();
  await expect(missedRow).toHaveCount(0);

  // Open carried-over task retains its overdue styling in Today
  await expect(yesterdayRow).toHaveClass(/is-overdue/);
  await expect(yesterdayRow.locator('[data-testid^="row-overdue-age-"]')).toHaveText('Yesterday');

  // Verify the logged task in Logbook has no overdue styling, age pill, or red deadline emphasis
  await page.getByTestId('nav-logbook').click();
  await expect(page.getByTestId('logbook-view')).toBeVisible();
  const loggedMissedRow = page
    .getByTestId('engine-task-row')
    .filter({ hasText: 'Carry over missed deadline task' });
  await expect(loggedMissedRow).toBeVisible();
  await expect(loggedMissedRow).not.toHaveClass(/is-overdue/);
  await expect(loggedMissedRow).not.toHaveAttribute('data-overdue', 'true');
  await expect(loggedMissedRow).not.toHaveAttribute('data-carried-over', 'true');
  await expect(loggedMissedRow.locator('[data-testid^="row-overdue-age-"]')).toHaveCount(0);
  await expect(loggedMissedRow.locator('[data-testid^="row-deadline-"]')).toHaveCount(0);

  expect(consoleErrors).toEqual([]);
  expect(pageErrors).toEqual([]);
});
