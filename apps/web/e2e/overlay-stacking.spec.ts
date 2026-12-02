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

  test('welcome stays above Lists, and sign-in layers above Preferences', async ({ page }) => {
    await expect(page.getByTestId('first-run-welcome-modal')).toBeVisible();
    await page.getByTestId('mtab-lists').click();
    await expectAbove(page, 'mobile-drawer-backdrop', 'mobile-tabbar');
    await expectAbove(page, 'mobile-lists-drawer', 'mobile-drawer-backdrop');
    await expectAbove(page, 'first-run-welcome-modal', 'mobile-lists-drawer');
    // Do not rely on the welcome card appearing after the drawer in the DOM.
    const [welcomeZ, drawerZ] = await Promise.all(
      ['first-run-welcome-modal', 'mobile-lists-drawer'].map(id =>
        page.getByTestId(id).evaluate(el => Number(getComputedStyle(el).zIndex)),
      ),
    );
    expect(welcomeZ).toBeGreaterThan(drawerZ);

    await page.getByTestId('drawer-prefs-btn').click();
    await page.getByTestId('pref-cat-account').click();
    await page.getByTestId('account-signin-btn').click();
    await expectAbove(page, 'auth-sheet-surface-scrim', 'preferences-backdrop');
    await expectAbove(page, 'auth-sheet-surface', 'auth-sheet-surface-scrim');

    await page.keyboard.press('Escape');
    await expect(page.getByTestId('auth-sheet-surface')).toHaveCount(0);
    await expect(page.getByTestId('preferences-view')).toBeVisible();
  });

  test('capture feedback stays above the Quick Entry When picker', async ({ page }) => {
    await page.getByTestId('mtab-add').click();
    await page.getByTestId('mob-quick-entry-input').fill('Review overlay stacking');
    await page.getByTestId('qe-save-next').click();
    await expect(page.getByTestId('toast')).toHaveText('Captured to-do');
    // The feedback can cover the trigger; open the picker with the keyboard while it is visible.
    await page.getByTestId('qe-when-pill').press('Enter');
    await expectAbove(page, 'toast', 'qe-pop-when');
  });
});
