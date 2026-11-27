import { expect, test } from '@playwright/test';

test.describe('M1-10 Mobile Shell', () => {
  test('enforces compact Today header <= 175px, zero overflow, swipe-left drawer, and tabbar auto-hide on phone', async ({
    page,
  }, testInfo) => {
    test.skip(testInfo.project.name !== 'phone', 'Mobile-only verification');

    await page.goto('/');
    await expect(page.getByTestId('mobile-topbar')).toBeVisible();
    await expect(page.getByTestId('mobile-tabbar')).toBeVisible();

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

    // Tag chips hidden until [#] toggled
    await expect(page.getByTestId('mob-tag-strip')).toBeHidden();
    await page.getByTestId('mob-filter-btn').click();
    await expect(page.getByTestId('mob-tag-strip')).toBeVisible();
    await page.getByTestId('mob-tag-design').click();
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

    // 4. Project view: 32px status strip, notes preview expand/collapse, hidden Archive heading
    await page.getByTestId('mobile-menu').click();
    await page.getByTestId('drawer-project-p-shell').click();
    await expect(page.getByTestId('mob-proj-status-strip')).toBeVisible();
    const stripBox = await page.getByTestId('mob-proj-status-strip').boundingBox();
    expect(stripBox).not.toBeNull();
    expect(stripBox!.height).toBeLessThanOrEqual(34);
    await expect(page.locator('[data-archive-heading]')).toHaveCount(0);

    await expect(page.getByTestId('mob-desc-toggle')).toContainText('Expand & edit notes');
    await page.getByTestId('mob-desc-toggle').click();
    await expect(page.getByTestId('mob-proj-notes-editor')).toBeVisible();
    await page.getByTestId('mob-desc-toggle').click();
    await expect(page.getByTestId('mob-proj-notes-preview')).toBeVisible();

    // Return to Today
    await page.getByTestId('mtab-today').click();

    // Center [+] button renders at 46x38px (not overridden to 42px)
    const addBtnBox = await page.getByTestId('mtab-add').boundingBox();
    expect(addBtnBox).not.toBeNull();
    expect(Math.round(addBtnBox!.width)).toBe(46);
    expect(Math.round(addBtnBox!.height)).toBe(38);

    // 5. Tab bar auto-hides during task editing and restores when switching views
    await page.getByTestId('edit-task-t-1').click();
    await expect(page.getByTestId('inline-task-editor')).toBeVisible();
    await expect(page.getByTestId('mobile-tabbar')).toBeHidden();
    await page.getByTestId('inline-task-editor-done').click();
    await expect(page.getByTestId('mobile-tabbar')).toBeVisible();

    // Switching view via topbar drawer while editing restores tabbar cleanly
    await page.getByTestId('edit-task-t-1').click();
    await expect(page.getByTestId('mobile-tabbar')).toBeHidden();
    await page.getByTestId('mobile-menu').click();
    await page.getByTestId('drawer-nav-inbox').click();
    await expect(page.getByTestId('mobile-tabbar')).toBeVisible();
  });

  test('keeps desktop 1360x880 shell 100% unaffected', async ({ page }, testInfo) => {
    test.skip(testInfo.project.name !== 'desktop', 'Desktop-only verification');

    await page.goto('/');
    await expect(page.getByTestId('workspace-sheet')).toBeVisible();
    await expect(page.getByTestId('focus-toggle')).toBeVisible();
    await expect(page.getByTestId('quick-find-trigger')).toBeVisible();
    await expect(page.getByTestId('quick-capture-input')).toBeVisible();
    await expect(page.getByTestId('mobile-topbar')).toHaveCount(0);
    await expect(page.getByTestId('mobile-tabbar')).toHaveCount(0);

    const overflow = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth);
  });
});
