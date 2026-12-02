import { expect, test } from '@playwright/test';

test.describe('M1-10 Mobile Shell', () => {
  test('enforces compact Today header <= 175px, zero overflow, swipe-left drawer, zero overlapping FABs, toast above tabbar, and tabbar auto-hide on phone', async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'phone', 'Mobile-only verification');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
    await expect(page.getByTestId('mobile-topbar')).toBeVisible();
    await expect(page.getByTestId('mobile-tabbar')).toBeVisible();
    await expect(page.getByTestId('quick-capture-input')).toHaveCount(0);

    // 1. Today header height <= 175px (both compact header alone and combined topbar + compact header)
    const topBarBox = await page.getByTestId('mobile-topbar').boundingBox();
    const headerBox = await page.getByTestId('mobile-compact-header').boundingBox();
    expect(topBarBox).not.toBeNull();
    expect(headerBox).not.toBeNull();
    expect(headerBox!.height).toBeLessThanOrEqual(175);
    expect(topBarBox!.height + headerBox!.height).toBeLessThanOrEqual(175);

    // Daytime tasks + This Evening immediately visible above the fold at 390x844
    const eveningSection = page.locator('section[aria-label="This Evening"]');
    const eveningBox = await eveningSection.boundingBox();
    const tabbarBox = await page.getByTestId('mobile-tabbar').boundingBox();
    expect(eveningBox).not.toBeNull();
    expect(tabbarBox).not.toBeNull();
    expect(eveningBox!.y).toBeLessThan(tabbarBox!.y);

    // Zero overlapping FABs: desktop dock absent, only tabbar fixed at bottom, center [+] unobstructed
    await expect(page.locator('.dock-wrap')).toHaveCount(0);
    const fixedOverlaps = await page.evaluate(() => {
      const tabbar = document.querySelector('[data-testid="mobile-tabbar"]');
      const addBtn = document.querySelector('[data-testid="mtab-add"]');
      if (!tabbar || !addBtn) return { fixedCount: -1, addBtnCovered: true };

      const tabRect = tabbar.getBoundingClientRect();
      const fixedEls = Array.from(document.querySelectorAll<HTMLElement>('*')).filter((el) => {
        const style = getComputedStyle(el);
        if (style.position !== 'fixed' || style.display === 'none' || style.visibility === 'hidden') {
          return false;
        }
        const rect = el.getBoundingClientRect();
        return rect.width > 0 && rect.height > 0 && rect.bottom > tabRect.top;
      });

      const addRect = addBtn.getBoundingClientRect();
      const topHit = document.elementFromPoint(
        addRect.left + addRect.width / 2,
        addRect.top + addRect.height / 2,
      );
      const addBtnCovered = !topHit || !addBtn.contains(topHit);

      return {
        fixedCount: fixedEls.length,
        addBtnCovered,
      };
    });
    expect(fixedOverlaps.fixedCount).toBe(1);
    expect(fixedOverlaps.addBtnCovered).toBe(false);

    // Center [+] button renders at 46x38px (not overridden to 42px) and opens Quick Entry bottom sheet
    const addBtnBox = await page.getByTestId('mtab-add').boundingBox();
    expect(addBtnBox).not.toBeNull();
    expect(Math.round(addBtnBox!.width)).toBe(46);
    expect(Math.round(addBtnBox!.height)).toBe(38);

    // Create a real Today task via Mobile Quick Entry bottom sheet
    await page.getByTestId('mtab-add').click();
    const quickEntrySheet = page.getByTestId('mobile-quick-entry-sheet');
    await expect(quickEntrySheet).toBeVisible();
    await expect(quickEntrySheet).toHaveAttribute('data-surface-mode', 'sheet');
    await page.getByTestId('mob-quick-entry-input').fill('Verify mobile spine rhythm today');
    await page.getByTestId('mob-quick-entry-submit').click();
    await expect(quickEntrySheet).toBeHidden();

    const todayRow = page
      .getByTestId('engine-task-row')
      .filter({ hasText: 'Verify mobile spine rhythm' });
    await expect(todayRow).toBeVisible();

    // Toast positioned cleanly above tabbar without overlap or horizontal clipping + Undo restores unlogged task
    await todayRow.locator('button.chk').click();
    await expect(todayRow).toHaveCount(0);
    const toastEl = page.getByTestId('toast');
    await expect(toastEl).toBeVisible();
    const toastBox = await toastEl.boundingBox();
    expect(toastBox).not.toBeNull();
    expect(toastBox!.y + toastBox!.height).toBeLessThan(tabbarBox!.y);
    expect(toastBox!.x).toBeGreaterThanOrEqual(0);
    expect(toastBox!.x + toastBox!.width).toBeLessThanOrEqual(390);
    await toastEl.locator('.toast-action').click();
    await expect(todayRow).toBeVisible();
    await expect(todayRow).not.toHaveClass(/completed/);

    // Create a real tag via Manage Tags in drawer, then verify tag chips stay hidden until [#] toggled
    await page.getByTestId('mobile-menu').click();
    await page.getByTestId('drawer-tags-btn').click();
    await page.getByTestId('manage-tags-input').fill('design');
    await page.getByTestId('manage-tags-submit').click();
    await page.keyboard.press('Escape');

    await expect(page.getByTestId('mob-tag-strip')).toBeHidden();
    await page.getByTestId('mob-filter-btn').click();
    await expect(page.getByTestId('mob-tag-strip')).toBeVisible();
    await page.locator('[data-tag-label="design"]').click();
    await expect(page.getByTestId('mob-tag-dot')).toBeVisible();
    // Clear active tag and close strip
    await page.getByTestId('mob-tag-all').click();
    await page.getByTestId('mob-filter-btn').click();
    await expect(page.getByTestId('mob-tag-strip')).toBeHidden();

    // 2. Zero horizontal overflow
    const overflow = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth);

    // 3. Lists drawer opens and dismisses via swipe-left gesture
    await page.getByTestId('mtab-lists').click();
    const drawer = page.getByTestId('mobile-lists-drawer');
    await expect(drawer).toBeVisible();

    const drawerRowBox = await page.getByTestId('drawer-nav-today').boundingBox();
    expect(drawerRowBox).not.toBeNull();
    expect(drawerRowBox!.height).toBeGreaterThanOrEqual(42);

    // Perform horizontal swipe-left gesture on the drawer
    await drawer.evaluate((el) => {
      const mkTouch = (x: number, y: number) =>
        new Touch({ identifier: 1, target: el, clientX: x, clientY: y });
      el.dispatchEvent(
        new TouchEvent('touchstart', {
          bubbles: true,
          cancelable: true,
          touches: [mkTouch(240, 200)],
          changedTouches: [mkTouch(240, 200)],
        }),
      );
      el.dispatchEvent(
        new TouchEvent('touchmove', {
          bubbles: true,
          cancelable: true,
          touches: [mkTouch(120, 204)],
          changedTouches: [mkTouch(120, 204)],
        }),
      );
      el.dispatchEvent(
        new TouchEvent('touchend', {
          bubbles: true,
          cancelable: true,
          touches: [],
          changedTouches: [mkTouch(120, 204)],
        }),
      );
    });
    await expect(drawer).toBeHidden();

    // 4. Project view: create a real Project, verify 32px status strip, mobile Add Heading & visible compact Archive icon, notes preview expand/collapse (auto-hides tabbar while editing)
    await page.getByTestId('mobile-menu').click();
    await page.getByTestId('drawer-new-list-trigger').click();
    await page.getByTestId('rc-name').fill('Web Foundation');
    await page.getByTestId('rc-save').click();

    await expect(page.getByTestId('mob-proj-status-strip')).toBeVisible();
    const stripBox = await page.getByTestId('mob-proj-status-strip').boundingBox();
    expect(stripBox).not.toBeNull();
    expect(stripBox!.height).toBeLessThanOrEqual(34);

    // Mobile Add Heading via MobileViewOptionsSheet opens inline heading composer -> compact Archive icon is visible and tappable
    await page.getByTestId('mob-more-btn').click();
    await page.getByTestId('mopt-proj-heading').click();
    await expect(page.getByTestId('inline-heading-form')).toBeVisible();
    await page.getByTestId('inline-heading-input').fill('Mobile Phase');
    await page.getByTestId('inline-heading-submit').click();
    const mobileArchiveBtn = page.locator('[data-archive-heading]').first();
    await expect(mobileArchiveBtn).toBeVisible();
    await mobileArchiveBtn.click();
    await expect(page.getByTestId('toast')).toContainText('Archived heading "Mobile Phase"');

    await expect(page.getByTestId('mob-desc-toggle')).toContainText('Expand & edit notes');
    await page.getByTestId('mob-desc-toggle').click();
    await expect(page.getByTestId('mob-proj-notes-editor')).toBeVisible();
    await expect(page.getByTestId('mobile-tabbar')).toBeHidden();
    await page.getByTestId('mob-desc-toggle').click();
    await expect(page.getByTestId('mob-proj-notes-preview')).toBeVisible();
    await expect(page.getByTestId('mobile-tabbar')).toBeVisible();

    // Return to Today
    await page.getByTestId('mtab-today').click();

    // 5. Tab bar auto-hides during task editing and restores on Done, Cancel, and switching views
    const editBtn = page.getByTestId('mobile-edit-task').first();
    await editBtn.click();
    await editBtn.click();
    await expect(page.getByTestId('inline-task-editor')).toBeVisible();
    await expect(page.getByTestId('mobile-tabbar')).toBeHidden();
    await page.getByTestId('inline-task-editor-done').click();
    await expect(page.getByTestId('mobile-tabbar')).toBeVisible();

    await page.getByTestId('mobile-edit-task').first().click();
    await page.getByTestId('mobile-edit-task').first().click();
    await expect(page.getByTestId('mobile-tabbar')).toBeHidden();
    await page.getByTestId('inline-task-editor-cancel').click();
    await expect(page.getByTestId('mobile-tabbar')).toBeVisible();

    // Switching view via topbar drawer while editing restores tabbar cleanly
    await page.getByTestId('mobile-edit-task').first().click();
    await page.getByTestId('mobile-edit-task').first().click();
    await expect(page.getByTestId('mobile-tabbar')).toBeHidden();
    await page.getByTestId('mobile-menu').click();
    await page.getByTestId('drawer-nav-inbox').click();
    await expect(page.getByTestId('mobile-tabbar')).toBeVisible();

    // Theme switch to Graphite Dark keeps toast above tabbar and zero horizontal overflow
    await page.getByTestId('mobile-menu').click();
    await page.getByTestId('drawer-theme-toggle').click();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'graphite');
    await page.keyboard.press('Escape');
    const darkToastBox = await page.getByTestId('toast').boundingBox();
    const darkTabbarBox = await page.getByTestId('mobile-tabbar').boundingBox();
    expect(darkToastBox).not.toBeNull();
    expect(darkTabbarBox).not.toBeNull();
    expect(darkToastBox!.y + darkToastBox!.height).toBeLessThan(darkTabbarBox!.y);

    const darkOverflow = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(darkOverflow.scrollWidth).toBeLessThanOrEqual(darkOverflow.innerWidth);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });

  test('keeps desktop 1360x880 shell 100% unaffected', async ({ page }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop-only verification');

    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await page.goto('/');
    await expect(page.getByTestId('workspace-sheet')).toBeVisible();
    await expect(page.getByTestId('focus-toggle')).toBeVisible();
    await expect(page.getByTestId('quick-find-trigger')).toBeVisible();
    await expect(page.getByTestId('quick-entry-trigger')).toHaveCount(0);
    await expect(page.getByTestId('dock-new-task')).toBeVisible();
    await expect(page.getByTestId('quick-capture-input')).toHaveCount(0);
    await expect(page.getByTestId('mobile-topbar')).toHaveCount(0);
    await expect(page.getByTestId('mobile-tabbar')).toHaveCount(0);

    const overflow = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth);

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
});
