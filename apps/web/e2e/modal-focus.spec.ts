import { expect, test } from '@playwright/test';

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('opending-first-run-completed', '1'));
  await page.goto('/');
  await expect(page.getByTestId('shell')).toHaveAttribute('data-engine-ready', 'true');
});

test('Quick Entry wraps focus, yields to its When picker, and restores the opener', async ({ page }, testInfo) => {
  const phone = testInfo.project.name === 'phone';
  const opener = page.getByTestId(phone ? 'mtab-add' : 'dock-new-task');
  const card = page.getByTestId('qe-card');
  const title = page.getByTestId(phone ? 'mob-quick-entry-input' : 'qe-title');
  const save = page.getByTestId(phone ? 'mob-quick-entry-submit' : 'qe-save');
  // Use keyboard activation so there is a connected, focused opener in either layout.
  await opener.press('Enter');
  await expect(title).toBeFocused();
  await title.fill('Review keyboard focus');
  await page.keyboard.press('Shift+Tab');
  await expect(save).toBeFocused();
  await page.keyboard.press('Tab');
  await expect(title).toBeFocused();

  const when = page.getByTestId('qe-when-pill');
  await when.press('Enter');
  const picker = page.getByTestId('qe-pop-when');
  await expect(picker).toHaveAttribute('data-surface-mode', phone ? 'sheet' : 'popover');
  const dateInput = page.getByTestId('qe-nl-when');
  await expect(dateInput).toBeFocused();
  if (phone) {
    await page.keyboard.press('Shift+Tab');
    await expect(picker.locator(':focus')).toHaveCount(1);
    await page.keyboard.press('Tab');
    await expect(dateInput).toBeFocused();
  }

  await page.keyboard.press('Escape');
  await expect(picker).toBeHidden();
  await expect(card).toBeVisible();
  await expect(phone ? when : title).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(card).toBeHidden();
  await expect(opener).toBeFocused();
});

test('Preferences yields to Sign In and Escape restores both focus levels', async ({ page }, testInfo) => {
  const opener = page.getByTestId(testInfo.project.name === 'phone' ? 'mtab-lists' : 'shortcuts-trigger');
  await opener.focus();
  await page.keyboard.press('ControlOrMeta+Comma');
  const preferences = page.getByTestId('preferences-view');
  await expect(preferences).toBeFocused();
  await page.getByTestId('pref-cat-account').click();
  const signIn = page.getByTestId('account-signin-btn');
  await signIn.press('Enter');
  const auth = page.getByTestId('auth-sheet-surface');
  await expect(page.getByTestId('auth-screen')).toBeVisible();
  await expect(auth).toHaveAttribute('aria-modal', 'true');
  await page.keyboard.press('Tab');
  await expect(auth.locator(':focus')).toHaveCount(1);

  await page.keyboard.press('Escape');
  await expect(auth).toBeHidden();
  await expect(preferences).toBeVisible();
  await expect(signIn).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(preferences).toBeHidden();
  await expect(opener).toBeFocused();
});
