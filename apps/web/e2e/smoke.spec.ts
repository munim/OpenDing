import { expect, test } from '@playwright/test';

const THEMES = [
  { id: 'paper', expectedPaper: '#fbfbfc' },
  { id: 'graphite', expectedPaper: '#181a1e' },
] as const;

for (const themeCase of THEMES) {
  test(`renders OpenDing shell cleanly in ${themeCase.id} theme with zero overflow and zero errors`, async ({
    page,
  }, testInfo) => {
    const consoleErrors: string[] = [];
    const pageErrors: string[] = [];

    page.on('console', (msg) => {
      if (msg.type() === 'error') {
        consoleErrors.push(msg.text());
      }
    });
    page.on('pageerror', (err) => {
      pageErrors.push(err.message);
    });

    await page.addInitScript((themeId: string) => {
      window.localStorage.setItem('opending-theme', themeId);
    }, themeCase.id);

    await page.goto('/');
    await expect(page.getByTestId('workspace-sheet')).toBeVisible();

    const activeTheme = await page.evaluate(() => document.documentElement.dataset.theme);
    expect(activeTheme).toBe(themeCase.id);

    const paperToken = await page.evaluate(() =>
      getComputedStyle(document.documentElement).getPropertyValue('--paper').trim(),
    );
    expect(paperToken.toLowerCase()).toBe(themeCase.expectedPaper);

    // Zero horizontal overflow check
    const overflow = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth);

    if (testInfo.project.name === 'desktop') {
      // Toggle Focus Mode via keyboard shortcut 'f'
      await page.keyboard.press('f');
      await expect(page.getByTestId('shell')).toHaveClass(/focus-mode/);
      await page.keyboard.press('f');
      await expect(page.getByTestId('shell')).not.toHaveClass(/focus-mode/);

      // Stacked FloatingSurface Esc layering
      await page.getByTestId('surface-options-trigger').click();
      await expect(page.getByTestId('options-surface')).toBeVisible();
      await page.getByTestId('nested-theme-trigger').click();
      await expect(page.getByTestId('nested-theme-surface')).toBeVisible();

      await page.keyboard.press('Escape');
      await expect(page.getByTestId('nested-theme-surface')).toBeHidden();
      await expect(page.getByTestId('options-surface')).toBeVisible();

      await page.keyboard.press('Escape');
      await expect(page.getByTestId('options-surface')).toBeHidden();
    } else {
      // Mobile: 5-slot bottom tab bar visible with >=42px touch targets, pills >=34px
      const tabbar = page.getByTestId('mobile-tabbar');
      await expect(tabbar).toBeVisible();

      const tabBox = await page.getByTestId('mtab-today').boundingBox();
      expect(tabBox).not.toBeNull();
      expect(tabBox!.height).toBeGreaterThanOrEqual(42);

      const pillBox = await page.getByTestId('schedule-popover-trigger').boundingBox();
      expect(pillBox).not.toBeNull();
      expect(pillBox!.height).toBeGreaterThanOrEqual(34);

      // Mobile FloatingSurface opens as bottom sheet with >=42px action rows
      await page.getByTestId('mob-more-btn').click();
      const sheet = page.getByTestId('options-surface');
      await expect(sheet).toBeVisible();
      await expect(sheet).toHaveAttribute('data-surface-mode', 'sheet');

      const sheetRowBox = await page.getByTestId('nested-theme-trigger').boundingBox();
      expect(sheetRowBox).not.toBeNull();
      expect(sheetRowBox!.height).toBeGreaterThanOrEqual(42);

      await page.keyboard.press('Escape');
      await expect(sheet).toBeHidden();
    }

    expect(consoleErrors).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
}
