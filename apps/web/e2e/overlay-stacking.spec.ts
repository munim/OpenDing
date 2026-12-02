import { expect, test, type Page } from '@playwright/test';

// A higher z-index alone does not prove paint order across stacking contexts.
async function expectAbove(page: Page, upperId: string, lowerId: string): Promise<void> {
  const upper = page.getByTestId(upperId);
  await expect(upper).toBeVisible();
  await expect(page.getByTestId(lowerId)).toBeVisible();
  await expect.poll(
    () => upper.evaluate((el, id) => {
      const lower = document.querySelector(`[data-testid="${id}"]`);
      if (!lower) return false;
      const upperBox = el.getBoundingClientRect();
      const lowerBox = lower.getBoundingClientRect();
      const left = Math.max(upperBox.left, lowerBox.left);
      const right = Math.min(upperBox.right, lowerBox.right);
      const top = Math.max(upperBox.top, lowerBox.top);
      const bottom = Math.min(upperBox.bottom, lowerBox.bottom);
      if (left >= right || top >= bottom) return false;
      const layers = document.elementsFromPoint((left + right) / 2, (top + bottom) / 2);
      const upperIndex = layers.indexOf(el);
      return upperIndex >= 0 && upperIndex < layers.indexOf(lower);
    }, lowerId),
    { message: `${upperId} should paint over ${lowerId} where they overlap` },
  ).toBe(true);
}

test.describe('Mobile overlay stacking', () => {
  test.beforeEach(async ({ page }, testInfo) => {
    test.skip(testInfo.project.name !== 'phone', 'Mobile overlays only');
    await page.goto('/');
    await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
  });

  test('Lists and its backdrop cover Welcome, and sign-in stays above Preferences', async ({ page }) => {
    const welcome = page.getByTestId('first-run-welcome-modal');
    const listsTab = page.getByTestId('mtab-lists');
    await expect(welcome).toBeVisible();
    await listsTab.tap();
    await expectAbove(page, 'mobile-drawer-backdrop', 'mobile-tabbar');
    await expectAbove(page, 'mobile-lists-drawer', 'mobile-drawer-backdrop');
    await expectAbove(page, 'mobile-lists-drawer', 'first-run-welcome-modal');

    // Welcome's close button protrudes past the drawer on the phone viewport.
    const welcomeClose = page.getByTestId('first-run-dismiss');
    const point = await welcomeClose.evaluate((button) => {
      const { left, top, width, height } = button.getBoundingClientRect();
      return { x: left + width / 2, y: top + height / 2 };
    });
    const hit = await page.evaluate(({ x, y }) => (
      document.elementFromPoint(x, y)?.closest('[data-testid]')?.getAttribute('data-testid')
    ), point);
    expect(hit).toBe('mobile-drawer-backdrop');
    await page.touchscreen.tap(point.x, point.y);
    await expect(page.getByTestId('mobile-lists-drawer')).toHaveCount(0);
    await expect(welcome).toBeVisible();
    await welcomeClose.tap();
    await expect(welcome).toHaveCount(0);

    await listsTab.tap();
    await page.getByTestId('drawer-prefs-btn').tap();
    await page.getByTestId('pref-cat-account').click();
    await page.getByTestId('account-signin-btn').click();
    await expectAbove(page, 'auth-sheet-surface-scrim', 'preferences-backdrop');
    await expectAbove(page, 'auth-sheet-surface', 'auth-sheet-surface-scrim');

    await page.keyboard.press('Escape');
    await expect(page.getByTestId('auth-sheet-surface')).toHaveCount(0);
    await expect(page.getByTestId('preferences-view')).toBeVisible();
  });

  test('Quick Entry works over Welcome, and the toast stays above its When picker', async ({ page }) => {
    await page.getByTestId('mtab-add').tap();
    await expect(page.getByTestId('first-run-welcome-modal')).toBeVisible();
    await page.getByTestId('mob-quick-entry-input').fill('Review overlay stacking');
    const whenPill = page.getByTestId('qe-when-pill');
    await whenPill.tap();
    await page.getByTestId('qe-when-today').tap();
    await page.getByTestId('qe-save-next').tap();
    await expect(page.getByTestId('toast')).toHaveText('Captured to-do');
    // The toast can cover the trigger; open the picker with the keyboard while it is visible.
    await whenPill.press('Enter');
    await expectAbove(page, 'toast', 'qe-pop-when');
  });
});
