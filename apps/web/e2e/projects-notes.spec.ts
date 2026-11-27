import { expect, test } from '@playwright/test';

const THEMES = ['paper', 'graphite'] as const;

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
    await page.getByTestId('quick-capture-input').fill('Audit quarterly roadmap');
    await page.getByTestId('quick-capture-submit').click();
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
    await page.getByTestId('quick-capture-input').fill('Polish release notes ~30m');
    await page.getByTestId('quick-capture-submit').click();
    await expect(page.getByTestId('project-unheaded-list')).toContainText('Polish release notes');

    await page.getByTestId('quick-capture-input').fill('Verify installer checksum ~15m');
    await page.getByTestId('quick-capture-submit').click();
    await expect(page.getByTestId('project-unheaded-list')).toContainText(
      'Verify installer checksum',
    );

    // Add a Someday task to verify collapsible Later section
    await page.getByTestId('schedule-popover-trigger').click();
    await page.getByTestId('schedule-surface').getByRole('button', { name: 'Someday' }).click();
    await page.getByTestId('quick-capture-input').fill('Post-launch retrospective');
    await page.getByTestId('quick-capture-submit').click();

    await expect(page.getByTestId('toggle-later')).toBeVisible();
    await expect(page.getByTestId('project-later-list')).toHaveCount(0);
    await page.getByTestId('toggle-later').click();
    await expect(page.getByTestId('project-later-list')).toContainText('Post-launch retrospective');

    // 3. Verify single-row v57 27px project metadata bar (Plan, Deadline, Tags, Effort sum, + Heading, •••)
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

    // 5. Inline checklist peek: open, add steps inline, toggle step, verify badge 1/2
    const firstTaskRow = page.getByTestId('project-unheaded-list').getByTestId('engine-task-row').first();
    const taskId = await firstTaskRow.getAttribute('data-task-id');
    expect(taskId).toBeTruthy();

    await page.getByTestId(`checklist-add-trigger-${taskId}`).click({ force: true });
    await expect(page.getByTestId(`inline-chk-peek-${taskId}`)).toBeVisible();

    const inlineAdd = page.getByTestId(`inline-chk-add-${taskId}`);
    await inlineAdd.fill('Draft changelog');
    await inlineAdd.press('Enter');
    await inlineAdd.fill('Tag v1.0 release');
    await inlineAdd.press('Enter');

    const badge = page.getByTestId(`checklist-badge-${taskId}`);
    await expect(badge).toContainText('0/2');

    // Toggle first step inline
    const firstStepCheckbox = page
      .getByTestId(`inline-chk-peek-${taskId}`)
      .locator('input[type="checkbox"]')
      .first();
    await firstStepCheckbox.click();
    await expect(badge).toContainText('1/2');

    // Collapse & re-expand peek via badge click
    await badge.click();
    await expect(page.getByTestId(`inline-chk-peek-${taskId}`)).toHaveCount(0);
    await badge.click();
    await expect(page.getByTestId(`inline-chk-peek-${taskId}`)).toBeVisible();

    // Complete 1 task in Calm Release so progress is 1/3 (33%)
    await firstTaskRow.locator('button.chk').click();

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
}
